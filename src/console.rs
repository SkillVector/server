use std::{
    io::{self, IsTerminal, Write},
    net::SocketAddr,
    thread,
};

use skillvector_server::AdminKey;
use tokio::sync::watch;

pub(super) fn is_interactive() -> bool {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return false;
    }
    // A background shell job can inherit a terminal. Reading it would raise SIGTTIN.
    #[cfg(unix)]
    unsafe {
        let foreground = libc::tcgetpgrp(libc::STDIN_FILENO);
        if foreground >= 0 && foreground != libc::getpgrp() {
            return false;
        }
    }
    true
}

pub(super) fn start(
    address: SocketAddr,
    admin: Option<(SocketAddr, AdminKey)>,
    exit: watch::Sender<()>,
    #[cfg(debug_assertions)] dev_password: Option<skillvector_server::app::DevPassword>,
) -> io::Result<()> {
    // A blocking terminal read must not hold up Tokio shutdown on SIGTERM.
    thread::Builder::new()
        .name("console".into())
        .spawn(move || {
            if let Err(error) = run(
                address,
                admin,
                exit,
                #[cfg(debug_assertions)]
                dev_password,
            ) {
                tracing::warn!(%error, "console disconnected");
            }
        })?;
    Ok(())
}

const BANNER: &str = ".....####.#...#.#####.#.....#........
....#.....#..#....#...#.....#........
.....###..###.....#...#.....#........
........#.#..#....#...#.....#........
....####..#...#.#####.#####.#####....
.....................................
.#...#.#####..####.#####..###..####..
.#...#.#.....#.......#...#...#.#...#.
.#...#.####..#.......#...#...#.####..
..#.#..#.....#.......#...#...#.#..#..
...#...#####..####...#....###..#...#.";

fn write_banner(out: &mut impl Write) -> io::Result<()> {
    out.write_all(b"\x1b[2J\x1b[H")?;
    let mut foreground = None;
    for row in BANNER.lines() {
        for pixel in row.bytes() {
            let filled = pixel == b'#';
            if foreground != Some(filled) {
                out.write_all(if filled { b"\x1b[39m" } else { b"\x1b[90m" })?;
                foreground = Some(filled);
            }
            out.write_all(b"#")?;
        }
        out.write_all(b"\n")?;
    }
    out.write_all(b"\x1b[39m")
}

fn run(
    address: SocketAddr,
    admin: Option<(SocketAddr, AdminKey)>,
    exit: watch::Sender<()>,
    #[cfg(debug_assertions)] dev_password: Option<skillvector_server::app::DevPassword>,
) -> io::Result<()> {
    let mut out = io::stdout();
    let mut line = String::new();
    write_banner(&mut out.lock())?;
    writeln!(out, "智向服务已启动。输入 help 查看命令，exit 停止服务。")?;
    loop {
        write!(out, "skillvector> ")?;
        out.flush()?;
        line.clear();
        if io::stdin().read_line(&mut line)? == 0 {
            writeln!(out, "\n控制台已关闭，服务继续运行。按 Ctrl+C 停止服务。")?;
            return Ok(());
        }
        let mut words = line.split_whitespace();
        match (words.next(), words.next(), words.next()) {
            (None, _, _) => continue,
            (Some("help"), None, _) => {
                writeln!(out, "  help             查看命令")?;
                writeln!(out, "  status           查看监听地址")?;
                if admin.is_some() {
                    writeln!(out, "  admin-key show   显示当前管理员密钥")?;
                    writeln!(out, "  admin-key reset  立即更换管理员密钥，旧密钥失效")?;
                }
                #[cfg(debug_assertions)]
                if dev_password.is_some() {
                    writeln!(out, "  dev-password show  显示当前开发者密码")?;
                }
                writeln!(out, "  exit             停止服务并退出")?;
            }
            (Some("status"), None, _) => {
                writeln!(out, "业务 API：http://{address}/api/v1")?;
                if let Some((addr, _)) = &admin {
                    writeln!(out, "管理后台：http://{addr}/admin")?;
                } else {
                    writeln!(out, "管理后台未启用。")?;
                }
            }
            #[cfg(debug_assertions)]
            (Some("dev-password"), Some("show"), None) if dev_password.is_some() => {
                writeln!(out.lock(), "{}", dev_password.as_ref().unwrap().as_str())?;
            }
            (Some("admin-key"), Some(action @ ("show" | "reset")), None) => {
                let Some((_, key)) = &admin else {
                    writeln!(out, "管理后台未启用。")?;
                    continue;
                };
                if action == "show" {
                    let mut stdout = out.lock();
                    stdout.write_all(key.snapshot().as_slice())?;
                    writeln!(stdout)?;
                } else {
                    key.rotate();
                    writeln!(out, "管理员密钥已重置。使用 admin-key show 查看新密钥。")?;
                }
            }
            (Some("exit"), None, _) => {
                let _ = exit.send(());
                return Ok(());
            }
            _ => writeln!(out, "命令或参数无效。输入 help 查看命令。")?,
        }
    }
}
