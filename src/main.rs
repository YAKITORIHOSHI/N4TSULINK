#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod guides;
mod link;
mod theme;
mod tools;

use std::{
    process::ExitCode,
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Result, anyhow, bail};
use rmcp::{ServiceExt as _, transport::stdio};
use tokio::runtime::Runtime;
use tokio_util::sync::CancellationToken;

use link::{Address, State};
use tools::{Computer, Shared};

const HELP: &str = "N4TSULINK gives any MCP app a permanent, private URL to this computer.

Usage: n4tsulink [COMMAND]

  (no command)  Open the window
  serve         Go online without a window, until you press Ctrl+C
  stdio         Serve one app on this computer, which starts this command itself
  --version     Show the version
  --help        Show this text";

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Error: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<()> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    match arguments
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        [] => app::open(Runtime::new()?),
        ["serve"] => Runtime::new()?.block_on(serve()),
        ["stdio"] => Runtime::new()?.block_on(async {
            let shared = Arc::<Shared>::default();
            let service = Computer(Arc::clone(&shared)).serve(stdio()).await?;
            service.waiting().await?;
            shared.stop_all().await;
            Ok(())
        }),
        ["--version" | "-V"] => {
            println!("n4tsulink {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        ["--help" | "-h"] => {
            println!("{HELP}");
            Ok(())
        }
        _ => bail!("Unknown command\n\n{HELP}"),
    }
}

async fn serve() -> Result<()> {
    let setup = link::check_setup().await;
    if !setup.can_start() {
        for step in app::setup_steps(&setup).iter().filter(|step| !step.done) {
            eprintln!("{}\n  {}", step.title, step.text);
            if let Some(command) = &step.command {
                eprintln!("  {command}");
            }
        }
        bail!("Finish the steps above, then try again.");
    }
    let address = Address {
        host: setup.host,
        secret: link::load_secret()?,
    };
    let shared = Arc::new(Shared::printing());
    let status = Arc::new(Mutex::new(State::Starting("Starting")));
    let stop = CancellationToken::new();
    let mut online = tokio::spawn(link::run(
        address.clone(),
        shared,
        stop.clone(),
        Arc::clone(&status),
    ));
    let mut said = String::new();
    loop {
        let message = match &*status.lock().unwrap() {
            State::Offline => String::new(),
            State::Starting(doing) => format!("{doing} ..."),
            State::NeedsApproval(page) => {
                format!("Allow Funnel on this page, then come back:\n  {page}")
            }
            State::Online(_) => format!(
                "Online. Your link:\n  {}\nAnyone with this link can use this computer. Press Ctrl+C to go offline.",
                address.url()
            ),
            State::Failed(error) => return Err(anyhow!("{error}")),
        };
        if message != said {
            println!("{message}");
            said = message;
        }
        tokio::select! {
            () = asked_to_stop() => {
                stop.cancel();
                online.await?;
                return Ok(());
            }
            _ = &mut online => {}
            () = tokio::time::sleep(Duration::from_millis(200)) => {}
        }
    }
}

async fn asked_to_stop() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let (Ok(mut terminate), Ok(mut hang_up)) = (
            signal(SignalKind::terminate()),
            signal(SignalKind::hangup()),
        ) {
            tokio::select! {
                _ = terminate.recv() => {}
                _ = hang_up.recv() => {}
                _ = tokio::signal::ctrl_c() => {}
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}
