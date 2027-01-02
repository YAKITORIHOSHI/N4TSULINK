#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod activity;
mod app;
mod bridge;
mod folders;
mod guides;
mod installed;
mod link;
mod names;
mod permissions;
#[cfg(windows)]
mod registry;
mod session;
mod startup;
mod theme;
mod tools;
mod tray;
mod update;

use std::{
    process::ExitCode,
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Result, anyhow, bail};
use rmcp::{ServiceExt as _, transport::stdio};
use tokio::runtime::Runtime;
use tokio_util::sync::CancellationToken;

use bridge::{Bridge, Door};
use folders::Folders;
use link::{Address, State};
use permissions::{Kind, Rule, Rules};
use tools::{Computer, Shared};

const HELP: &str = "N4TSULINK gives any MCP app a permanent, private URL to this computer.

Usage: n4tsulink [COMMAND]

  (no command)  Open the window, or show the one that is open already
  start         Open without the window, in the system tray. The switch under
                Setup makes your computer do this when you sign in
  serve         Go online without a window, until you press Ctrl+C
  stdio         Serve one app on this computer, which starts this command itself
  permit        Show what apps may do
  permit read|change|run allow|ask|block
                Change it. Without a window, ask refuses, because nobody can answer
  folders       Show the project folders, where apps should work
  folders add|remove|on|off FOLDER
                Change the list, or switch one of them on or off
  devices       Show your other devices, and which of them apps can use through this one
  bridge on|off Let your devices reach each other through this computer, or not
  update        Install the newest version now
  close         Quit the copy that is open. Ends with code 3 if there is none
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
    // An update may replace the file while this program runs.
    update::executable();
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    match arguments
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        [] => session::run(Runtime::new()?, &[]),
        [startup::WORD] => session::run(Runtime::new()?, &[startup::WORD]),
        // How N4TSULINK starts itself after an update.
        ["resume", words @ ..] => session::run(Runtime::new()?, words),
        ["update"] => Runtime::new()?.block_on(update_now()),
        // The installer names the program that it is about to change.
        ["close", programs @ ..] => {
            let programs: Vec<_> = programs.iter().map(Into::into).collect();
            if !session::end_running(&link::settings_file("")?, &programs)? {
                std::process::exit(3);
            }
            Ok(())
        }
        ["serve"] => Runtime::new()?.block_on(serve()),
        ["stdio"] => Runtime::new()?.block_on(async {
            let shared = Arc::new(Shared::load(false));
            let service = Computer::new(Arc::clone(&shared)).serve(stdio()).await?;
            service.waiting().await?;
            shared.end_own().await;
            Ok(())
        }),
        ["devices"] => {
            let bridge = Arc::new(Bridge::new(link::load_switch(bridge::SETTING)));
            println!(
                "{}",
                Runtime::new()?
                    .block_on(bridge.list(&Folders::load()))
                    .trim_end()
            );
            Ok(())
        }
        ["folders"] => {
            let folders = Folders::load();
            let found = Runtime::new()?.block_on(folders.found_all());
            for (folder, (name, there)) in folders.list().iter().zip(found) {
                let state = if folder.on { "on " } else { "off" };
                let missing = if there { "" } else { "  (not there now)" };
                println!("{state}  {name}{missing}");
            }
            Ok(())
        }
        [
            "folders",
            change @ ("add" | "remove" | "on" | "off"),
            folder,
        ] => {
            let folder = std::path::absolute(folder)?;
            let folders = Folders::load();
            match *change {
                "add" => folders.add(folder)?,
                "remove" => folders.remove(&folder)?,
                on => folders.switch(&folder, on == "on")?,
            }
            println!("Restart N4TSULINK to use the new list.");
            Ok(())
        }
        ["bridge", choice @ ("on" | "off")] => {
            link::save_switch(bridge::SETTING, *choice == "on")?;
            println!("The bridge is {choice}. Restart N4TSULINK to use it.");
            Ok(())
        }
        ["permit"] => {
            for kind in Kind::ALL {
                println!("{:<7} {:?}", kind.word(), Rules::load().get(kind));
            }
            Ok(())
        }
        ["permit", kind, rule] => {
            let kind = Kind::ALL.into_iter().find(|known| known.word() == *kind);
            let rule = serde_json::from_value::<Rule>((*rule).into());
            let (Some(kind), Ok(rule)) = (kind, rule) else {
                bail!("Use: n4tsulink permit read|change|run allow|ask|block");
            };
            let mut rules = Rules::load();
            rules.set(kind, rule);
            rules.save()?;
            println!("{}: {rule:?}. Restart N4TSULINK to use it.", kind.name());
            Ok(())
        }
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

/// What to tell the user about an update without a window.
fn news(state: update::State) -> String {
    use update::State::*;
    match state {
        Idle | Checking | Newest | Downloading(..) => String::new(),
        Installed(version) => format!(
            "Version {version} is installed. It runs the next time that you start N4TSULINK."
        ),
        NeedsPassword(version) => format!(
            "Version {version} is there. To install it: {}",
            update::BY_COMMAND
        ),
        ByHand(version, reason) => format!(
            "Version {version} is there. {reason} Get it here:\n  {}",
            update::RELEASES_PAGE
        ),
        Failed(error) => format!("Could not update. {error}"),
    }
}

async fn update_now() -> Result<()> {
    let updates = update::Updates::load();
    updates.update().await;
    match updates.state() {
        update::State::Newest => println!("{} is the newest version.", update::VERSION),
        state @ update::State::Failed(_) => bail!("{}", news(state)),
        state => println!("{}", news(state)),
    }
    Ok(())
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
    let rules = Rules::load();
    for kind in Kind::ALL {
        if rules.get(kind) == Rule::Ask {
            println!(
                "\"{}\" is refused, because nobody can answer without a window. To allow it: n4tsulink permit {} allow",
                kind.name(),
                kind.word()
            );
        }
    }
    let shared = Arc::new(Shared::load(true));
    let bridge = Arc::clone(&shared.bridge);
    let status = Arc::new(Mutex::new(State::Starting("Starting")));
    let stop = CancellationToken::new();
    let updates = Arc::new(update::Updates::load());
    let updating = Arc::clone(&updates);
    tokio::spawn(async move { updating.keep_current().await });
    let door = tokio::spawn(bridge::keep_open(Arc::clone(&shared), stop.clone()));
    let mut online = tokio::spawn(link::run(
        address.clone(),
        shared,
        stop.clone(),
        Arc::clone(&status),
    ));
    let mut said = [const { String::new() }; 3];
    loop {
        let of_bridge = match bridge.door() {
            Door::Closed => String::new(),
            Door::Open => "Bridge: your other devices reach this computer, and your link reaches them.\n  To stop that: n4tsulink bridge off".into(),
            Door::Stuck(reason) => format!("Bridge: {reason}"),
        };
        let of_link = match &*status.lock().unwrap() {
            State::Offline => String::new(),
            State::Starting(doing) => format!("{doing} ..."),
            State::NeedsApproval(page) => {
                format!("Allow Funnel on this page, then come back:\n  {page}")
            }
            State::Online(_) => format!(
                "Online. Your link:\n  {}\nKeep it secret, like a password. Press Ctrl+C to go offline.",
                address.url()
            ),
            State::Failed(error) => return Err(anyhow!("{error}")),
        };
        let of_update = match updates.state() {
            // It tries again by itself.
            update::State::Failed(_) => String::new(),
            state => news(state),
        };
        let messages = [of_bridge, of_link, of_update];
        for (message, said) in messages.into_iter().zip(&mut said) {
            if message != *said {
                println!("{message}");
                *said = message;
            }
        }
        tokio::select! {
            () = asked_to_stop() => {
                stop.cancel();
                let _ = tokio::join!(online, door);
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
