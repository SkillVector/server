//! Local control plane. Only the server's OS user can read or rotate the key.
use std::{
    env,
    ffi::OsString,
    fs::{self, File},
    io::{self, Write},
    os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt},
    path::PathBuf,
    time::Duration,
};

use skillvector_server::AdminKey;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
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
}

impl Control {
    pub fn bind(key: AdminKey) -> io::Result<Self> {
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
        })
    }

    pub async fn serve(&self) -> io::Result<()> {
        loop {
            let (mut stream, _) = self.listener.accept().await?;
            // Client disconnects and timeouts must not stop either HTTP server.
            let _ = timeout(TIMEOUT, self.handle(&mut stream)).await;
        }
    }

    async fn handle(&self, stream: &mut UnixStream) -> io::Result<()> {
        check_peer(stream)?;
        match stream.read_u8().await? {
            b'S' => stream.write_all(self.key.snapshot().as_slice()).await,
            b'R' => {
                self.key.rotate();
                stream.write_all(b"OK").await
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
    let path = directory(false)?.join("control.sock");
    timeout(TIMEOUT, async {
        let mut stream = UnixStream::connect(path).await?;
        check_peer(&stream)?;
        stream.write_u8(operation).await?;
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
