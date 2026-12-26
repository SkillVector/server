//! Local control plane. Only the server's OS user can read or rotate the key.
use std::{
    env,
    ffi::OsString,
    fs::{self, File},
    io::{self, Write},
    net::SocketAddr,
    os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt},
    path::PathBuf,
    time::{Duration, Instant},
};

use skillvector_server::{app::Diagnostics, AdminKey};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{UnixListener, UnixStream},
    time::timeout,
};
use zeroize::Zeroizing;

const TIMEOUT: Duration = Duration::from_secs(3);

fn uid() -> u32 {
    // SAFETY: geteuid has no arguments or preconditions.
    unsafe { libc::geteuid() }
}

fn directory(create: bool) -> io::Result<PathBuf> {
    let path = env::var_os("ADMIN_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("./data/admin-run"));
    if create {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&path)?;
    }
    let meta = fs::symlink_metadata(&path)?;
    if !meta.is_dir() || meta.uid() != uid() || meta.mode() & 0o077 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "ADMIN_RUNTIME_DIR must be a private directory owned by the service user (0700)",
        ));
    }
    Ok(path)
}

fn check_peer(stream: &UnixStream) -> io::Result<()> {
    if stream.peer_cred()?.uid() != uid() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

pub struct Control {
    listener: UnixListener,
    path: PathBuf,
    _lock: File,
    key: AdminKey,
    address: SocketAddr,
    admin_address: SocketAddr,
    started: Instant,
    diagnostics: Diagnostics,
    #[cfg(debug_assertions)]
    dev_password: Option<skillvector_server::app::DevPassword>,
}

impl Control {
    pub fn bind(
        key: AdminKey,
        address: SocketAddr,
        admin_address: SocketAddr,
        diagnostics: Diagnostics,
        #[cfg(debug_assertions)] dev_password: Option<skillvector_server::app::DevPassword>,
    ) -> io::Result<Self> {
        let dir = directory(true)?;
        // Serialize startup and stale socket removal, including after SIGKILL.
        let lock = File::options()
            .create(true)
            .append(true)
            .open(dir.join("lock"))?;
        lock.try_lock()?;
        let path = dir.join("control.sock");
        if let Ok(meta) = fs::symlink_metadata(&path) {
            if meta.file_type().is_socket() && meta.uid() == uid() {
                fs::remove_file(&path)?;
            }
        }
        let listener = UnixListener::bind(&path)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        Ok(Self {
            listener,
            path,
            _lock: lock,
            key,
            address,
            admin_address,
            started: Instant::now(),
            diagnostics,
            #[cfg(debug_assertions)]
            dev_password,
        })
    }

    pub async fn serve(&self) -> io::Result<()> {
        loop {
            let (stream, _) = self.listener.accept().await?;
            // Client disconnects and timeouts must not stop either HTTP server.
            let _ = timeout(TIMEOUT, self.handle(stream)).await;
        }
    }

    async fn handle(&self, mut stream: UnixStream) -> io::Result<()> {
        check_peer(&stream)?;
        match stream.read_u8().await? {
            b'L' => {
                // Only long-lived subscriptions leave the serial command loop.
                if self.diagnostics.requests.receiver_count() >= 16 {
                    return Err(io::Error::other("too many log subscribers"));
                }
                let mut events = self.diagnostics.requests.subscribe();
                stream.write_all(b"OK").await?;
                tokio::spawn(async move {
                    use tokio::sync::broadcast::error::RecvError;
                    loop {
                        let line = tokio::select! {
                            _ = stream.read_u8() => break,
                            event = events.recv() => match event {
                                Ok(line) => line,
                                Err(RecvError::Lagged(n)) => format!("已跳过 {n} 条请求日志\n").into(),
                                Err(RecvError::Closed) => break,
                            }
                        };
                        if !matches!(
                            timeout(TIMEOUT, stream.write_all(line.as_bytes())).await,
                            Ok(Ok(()))
                        ) {
                            break;
                        }
                    }
                });
                Ok(())
            }
            b'I' => {
                let ready = timeout(Duration::from_secs(1), self.diagnostics.ready()).await;
                let db = if matches!(ready, Ok(true)) {
                    "就绪"
                } else {
                    "不可用"
                };
                let status = format!(
                    "服务运行中  PID {}  已运行 {} 秒  数据库{db}\n业务 API：http://{}/api/v1\n管理后台：http://{}/admin",
                    std::process::id(), self.started.elapsed().as_secs(), self.address, self.admin_address
                );
                stream.write_all(status.as_bytes()).await
            }
            b'T' => {
                let stats = self.diagnostics.stats().await.map_err(io::Error::other)?;
                stream.write_all(stats.as_bytes()).await
            }
            b'S' => stream.write_all(self.key.snapshot().as_slice()).await,
            b'R' => {
                self.key.rotate();
                stream.write_all(b"OK").await
            }
            #[cfg(debug_assertions)]
            b'D' => {
                let Some(password) = &self.dev_password else {
                    stream.write_u16(0).await?;
                    return Ok(());
                };
                let len = u16::try_from(password.len()).map_err(|_| io::ErrorKind::InvalidData)?;
                stream.write_u16(len).await?;
                stream.write_all(password.as_bytes()).await
            }
            _ => Err(io::ErrorKind::InvalidInput.into()),
        }
    }
}

impl Drop for Control {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

async fn connect(operation: u8) -> io::Result<UnixStream> {
    let path = directory(false)?.join("control.sock");
    let mut stream = UnixStream::connect(path).await?;
    check_peer(&stream)?;
    stream.write_u8(operation).await?;
    Ok(stream)
}

async fn report(operation: u8) -> io::Result<String> {
    timeout(TIMEOUT, async {
        let stream = connect(operation).await?;
        let mut text = String::new();
        stream.take(4096).read_to_string(&mut text).await?;
        if text.is_empty()
            || text.len() == 4096
            || text.contains(|c: char| c.is_control() && c != '\n')
        {
            return Err(io::Error::other(
                "服务未返回有效报告，请检查后端版本和数据库。",
            ));
        }
        Ok(text)
    })
    .await?
}

pub async fn status() -> io::Result<String> {
    report(b'I').await
}

pub async fn stats() -> io::Result<String> {
    report(b'T').await
}

pub async fn logs() -> io::Result<()> {
    let stream = timeout(TIMEOUT, async {
        let mut stream = connect(b'L').await?;
        let mut ack = [0; 2];
        stream.read_exact(&mut ack).await?;
        if &ack != b"OK" {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok::<_, io::Error>(stream)
    })
    .await??;
    println!("实时请求日志，按回车或 Ctrl+C 返回。");
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line).await? == 0 {
            return Err(io::Error::other("日志连接已断开。"));
        }
        io::stdout().write_all(line.as_bytes())?;
    }
}

#[cfg(debug_assertions)]
pub async fn show_dev_password() -> io::Result<()> {
    use std::io::IsTerminal;

    if !io::stdout().is_terminal() {
        return Err(io::Error::other("use a private terminal"));
    }
    timeout(TIMEOUT, async {
        let mut stream = connect(b'D').await?;
        // Account passwords contain at most 128 UTF-8 characters.
        let len = usize::from(
            stream
                .read_u16()
                .await
                .map_err(|_| io::Error::other("command unavailable on this server"))?,
        );
        if len == 0 {
            return Err(io::Error::other("development password unavailable"));
        }
        let mut buf = Zeroizing::new([0u8; 128 * 4]);
        let bytes = buf.get_mut(..len).ok_or(io::ErrorKind::InvalidData)?;
        stream.read_exact(bytes).await?;
        let password = std::str::from_utf8(bytes).map_err(|_| io::ErrorKind::InvalidData)?;
        if password.contains(char::is_control) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        writeln!(io::stdout().lock(), "{password}")
    })
    .await?
}

pub async fn command(action: OsString) -> io::Result<()> {
    let operation = match action.to_str() {
        Some("show") => b'S',
        Some("reset") => b'R',
        _ => {
            return Err(io::Error::other(
                "usage: skillvector-server admin-key show|reset",
            ))
        }
    };
    timeout(TIMEOUT, async {
        let mut stream = connect(operation).await?;
        if operation == b'S' {
            let mut key = Zeroizing::new([0u8; 64]);
            stream.read_exact(key.as_mut_slice()).await?;
            if !key.iter().all(u8::is_ascii_alphanumeric) {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let mut stdout = io::stdout().lock();
            stdout.write_all(key.as_slice())?;
            stdout.write_all(b"\n")
        } else {
            let mut ack = [0; 2];
            stream.read_exact(&mut ack).await?;
            if &ack != b"OK" {
                return Err(io::ErrorKind::InvalidData.into());
            }
            println!("管理员密钥已重置。使用 admin-key show 查看新密钥。");
            Ok(())
        }
    })
    .await?
}
