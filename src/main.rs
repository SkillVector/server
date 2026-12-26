mod console;
#[cfg(unix)]
mod control;
mod db_cli;

use std::{error::Error, future::IntoFuture};

use axum::serve;
use skillvector_server::{app, config::Config};
use tokio::{net::TcpListener, sync::watch};
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args_os().skip(1);
    if let Some(command) = args.next() {
        #[cfg(unix)]
        if command == "console" && args.len() == 0 {
            let code = console::attach().await?;
            if code != 0 {
                std::process::exit(code);
            }
            return Ok(());
        }
        if command == "db" && args.len() == 1 {
            return db_cli::run(&args.next().unwrap());
        }
        #[cfg(unix)]
        if command == "smtp" && args.len() == 1 {
            let action = args.next().unwrap();
            if action == "set" || action == "status" || action == "clear" {
                return Err("use skillvector smtp set|status|clear on the deployment host".into());
            }
        }
        #[cfg(unix)]
        if command == "admin-key" && args.len() == 1 {
            return Ok(control::command(args.next().unwrap()).await?);
        }
        #[cfg(all(unix, debug_assertions))]
        if command == "dev-password"
            && args.len() == 1
            && args.next().is_some_and(|action| action == "show")
            && std::env::var("APP_ENV").as_deref() == Ok("development")
        {
            return Ok(control::show_dev_password().await?);
        }
        return Err(
            "usage: skillvector-server [console | db set|status|reset | admin-key show|reset | dev-password show]".into(),
        );
    }

    let interactive = console::is_interactive();
    init_tracing(interactive);
    let mut config = Config::from_env()?;
    let bind_address = config.bind_address;
    let admin_config = config.admin.take();
    let state = app::AppState::initialize(config).await?;
    let listener = TcpListener::bind(bind_address).await?;
    let address = listener.local_addr()?;
    let mut admin_console = None;
    #[cfg(unix)]
    let admin = if let Some(config) = admin_config {
        let listener = TcpListener::bind(config.bind_address).await?;
        let key = skillvector_server::AdminKey::generate();
        let control = control::Control::bind(
            key.clone(),
            address,
            listener.local_addr()?,
            state.diagnostics(),
            #[cfg(debug_assertions)]
            state.dev_password.clone(),
        )?;
        admin_console = Some((listener.local_addr()?, key.clone()));
        Some((listener, state.admin_router(key), control))
    } else {
        None
    };
    #[cfg(not(unix))]
    if admin_config.is_some() {
        return Err("admin control requires Unix domain sockets".into());
    }

    info!(%address, "server listening");
    if let Some((address, _)) = &admin_console {
        info!(%address, "internal admin listening");
    }
    let (exit, stop) = watch::channel(());
    if interactive {
        console::start(
            address,
            admin_console,
            exit,
            #[cfg(debug_assertions)]
            state.dev_password.clone(),
        )?;
    }
    let public = serve(listener, app::router(state)).with_graceful_shutdown(shutdown(stop.clone()));
    #[cfg(unix)]
    if let Some((listener, router, control)) = admin {
        let internal = serve(listener, router).with_graceful_shutdown(shutdown(stop));
        tokio::select! {
            result = async { tokio::try_join!(public.into_future(), internal.into_future()) } => { result?; }
            result = control.serve() => result?,
        }
        return Ok(());
    }
    public.await?;

    Ok(())
}

fn init_tracing(interactive: bool) {
    // Keep routine access logs off the input line unless explicitly requested.
    let default = if interactive {
        "info,skillvector_server::request_id=warn"
    } else {
        "info"
    };
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default));
    tracing_subscriber::fmt().with_env_filter(filter).init();
}

async fn shutdown(mut stop: watch::Receiver<()>) {
    tokio::select! {
        Ok(()) = stop.changed() => {},
        _ = shutdown_signal() => {},
    }
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        let terminate = async {
            match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
                Ok(mut signal) => {
                    signal.recv().await;
                }
                Err(error) => warn!(%error, "failed to register SIGTERM handler"),
            }
        };

        tokio::select! {
            result = tokio::signal::ctrl_c() => {
                if let Err(error) = result {
                    warn!(%error, "failed to listen for Ctrl-C");
                }
            }
            _ = terminate => {}
        }
    }

    #[cfg(not(unix))]
    if let Err(error) = tokio::signal::ctrl_c().await {
        warn!(%error, "failed to listen for Ctrl-C");
    }

    info!("shutdown signal received");
}
