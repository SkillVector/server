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

#[cfg(unix)]
pub(super) async fn attach() -> io::Result<i32> {
    use crate::control;

    if !is_interactive() {
        return Err(io::Error::other("请在私有交互终端运行，SSH 连接请加 -t。"));
    }
    let status = control::status().await?;
    let mut out = io::stdout();
    write_banner(&mut out.lock())?;
    writeln!(
        out,
        "已连接智向服务。输入 help 查看命令，exit 仅断开控制台。"
    )?;
    writeln!(out, "{status}")?;

    // A blocked terminal read must not delay exit on Ctrl+C or SSH disconnect.
    let (tx, mut lines) = tokio::sync::mpsc::channel(1);
    thread::Builder::new().name("input".into()).spawn(move || {
        for line in io::stdin().lines() {
            if tx.blocking_send(line).is_err() {
                break;
            }
        }
    })?;
    loop {
        write!(out, "skillvector> ")?;
        out.flush()?;
        let line = tokio::select! {
            line = lines.recv() => match line {
                Some(line) => line?,
                None => break,
            },
            signal = tokio::signal::ctrl_c() => { signal?; break; }
        };
        let mut words = line.split_whitespace();
        let result = match (words.next(), words.next(), words.next()) {
            (None, _, _) => continue,
            (Some("help"), None, _) => writeln!(out, "  help             查看命令\n  status           查看服务状态和监听地址\n  stats            查看用户和业务统计\n  logs             实时查看请求，按回车或 Ctrl+C 返回\n  admin-key show   显示管理员密钥，请使用私有终端\n  admin-key reset  立即更换管理员密钥，旧密钥失效\n  smtp set|status|clear  配置邮件\n  db set|status|reset     配置数据库\n  exit             断开控制台，服务继续运行"),
            (Some("status"), None, _) => control::status().await.map(|text| println!("{text}")),
            (Some("stats"), None, _) => control::stats().await.map(|text| println!("{text}")),
            (Some("logs"), None, _) => tokio::select! {
                result = control::logs() => result,
                signal = tokio::signal::ctrl_c() => { writeln!(out)?; signal }
                line = lines.recv() => match line {
                    Some(line) => line.map(|_| ()),
                    None => break,
                },
            },
            (Some("admin-key"), Some(action @ ("show" | "reset")), None) => {
                control::command(action.into()).await
            }
            // The privileged deployment wrapper maps these codes to fixed actions.
            (Some("db"), Some("set"), None) => return Ok(42),
            (Some("db"), Some("status"), None) => return Ok(43),
            (Some("db"), Some("reset"), None) => return Ok(44),
            (Some("smtp"), Some("set"), None) => return Ok(45),
            (Some("smtp"), Some("status"), None) => return Ok(46),
            (Some("smtp"), Some("clear"), None) => return Ok(47),
            (Some("exit"), None, _) => break,
            _ => writeln!(out, "命令或参数无效。输入 help 查看命令。"),
        };
        if let Err(error) = result {
            writeln!(out, "命令失败：{error}")?;
        }
    }
    writeln!(out, "已断开控制台。")?;
    Ok(0)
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
                writeln!(out, "  db set|status|reset  配置下次启动使用的数据库")?;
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
            (Some("db"), Some(action @ ("set" | "status" | "reset")), None) => {
                if let Err(error) = crate::db_cli::run(action.as_ref()) {
                    writeln!(out, "数据库配置失败，{error}")?;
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
