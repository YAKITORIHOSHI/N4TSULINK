//! What goes on whether or not the window is open: the link, the bridge, updates and the tray.

use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, ensure};
use eframe::egui;
use tokio::{runtime::Runtime, task::JoinHandle};
use tokio_util::sync::CancellationToken;

use crate::{
    app, bridge, installed,
    link::{self, Address, Setup, State, Status, load_switch, save_switch, settings_file},
    startup,
    tools::Shared,
    tray::Tray,
    update::{self, Updates},
};

/// How long nobody has used this computer or the window before an update restarts it.
const RESTART_AFTER: Duration = Duration::from_secs(10 * 60);
/// How long the desktop has at sign-in to show its tray.
const TRAY_AFTER: Duration = Duration::from_secs(30);
/// How often, and with which pauses, the link tries to come back by itself.
const RETURNS: u32 = 120;
const RETURN_AFTER: Duration = Duration::from_secs(5);
/// The name of the switch among the settings.
const TRAY_SETTING: &str = "tray";
/// The file that the copy that runs keeps locked.
const RUNNING: &str = "running";
/// The file that a second copy leaves for the first one.
const SHOW: &str = "show";
/// The file that asks the copy that runs to end.
const QUIT: &str = "quit";
/// The file that is there from the time the user goes online until they go offline.
const ONLINE: &str = "online";

/// What the user chose in the tray's menu, or what else the main thread has to look at.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Event {
    Open,
    Switch,
    Restart,
    Quit,
    Look,
}

/// Reaches the main thread, which either draws the window or waits in the tray.
pub struct Caller {
    events: mpsc::Sender<Event>,
    window: Mutex<Option<egui::Context>>,
}

impl Caller {
    pub fn call(&self, event: Event) {
        let _ = self.events.send(event);
        if let Some(window) = &*self.window.lock().unwrap() {
            window.request_repaint();
        }
    }
}

/// What the tray shows.
#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    pub online: bool,
    pub state: &'static str,
    /// What the menu offers: going online or offline.
    pub switch: &'static str,
    /// The version that waits for a restart.
    pub update: Option<String>,
}

pub struct Session {
    pub runtime: Runtime,
    pub secret: Result<String, String>,
    pub shared: Arc<Shared>,
    pub status: Status,
    pub setup: Arc<Mutex<Setup>>,
    pub updates: Arc<Updates>,
    /// When the user last did something in the window.
    pub touched: Instant,
    online: Option<(CancellationToken, JoinHandle<()>)>,
    /// Lets the user's other devices in.
    door: Option<(CancellationToken, JoinHandle<()>)>,
    /// The user wants to be online, so the link comes back by itself when it fails: how often it
    /// still tries, and when next. Also after an update, or when this computer was off.
    returning: Option<(u32, Instant)>,
    caller: Arc<Caller>,
    events: mpsc::Receiver<Event>,
    tray: Option<Tray>,
    keep_in_tray: bool,
    /// Started at sign-in, and the user has not opened the window yet. Until then, it is in the
    /// tray, whatever the user chose for closing the window.
    unseen: bool,
    /// The user went online from the tray, and has not yet seen how that went.
    going_online: bool,
    /// Set once the program is to end, with the words for starting it anew after an update.
    end: Option<Vec<&'static str>>,
}

impl Session {
    fn new(runtime: Runtime, returning: bool) -> Self {
        startup::mend();
        installed::mend();
        if !returning {
            let _ = settings_file(ONLINE).map(fs::remove_file);
        }
        let (sender, events) = mpsc::channel();
        let caller = Arc::new(Caller {
            events: sender,
            window: Mutex::default(),
        });
        let setup = Arc::<Mutex<Setup>>::default();
        let shared = Arc::new(Shared::load(false));
        let asking = Arc::clone(&caller);
        shared.permissions.ask_with(move || {
            use egui::{UserAttentionType, ViewportCommand};
            if let Some(window) = &*asking.window.lock().unwrap() {
                window.send_viewport_cmd(ViewportCommand::Minimized(false));
                window.send_viewport_cmd(ViewportCommand::RequestUserAttention(
                    UserAttentionType::Critical,
                ));
                window.send_viewport_cmd(ViewportCommand::Focus);
            }
            asking.call(Event::Look);
        });
        let (latest, changing) = (Arc::clone(&setup), Arc::clone(&caller));
        runtime.spawn(async move {
            loop {
                let found = link::check_setup().await;
                let ready = found.can_start() && found.funnel;
                let changed = *latest.lock().unwrap() != found;
                if changed {
                    *latest.lock().unwrap() = found;
                    changing.call(Event::Look);
                }
                tokio::time::sleep(Duration::from_secs(if ready { 15 } else { 3 })).await;
            }
        });
        let asked = Arc::clone(&caller);
        runtime.spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_millis(500)).await;
                for (name, event) in [(SHOW, Event::Open), (QUIT, Event::Quit)] {
                    if settings_file(name).is_ok_and(|file| fs::remove_file(file).is_ok()) {
                        asked.call(event);
                    }
                }
            }
        });
        let updates = Arc::new(Updates::load());
        let updating = Arc::clone(&updates);
        runtime.spawn(async move { updating.keep_current().await });
        let stop = CancellationToken::new();
        let door = runtime.spawn(bridge::keep_open(Arc::clone(&shared), stop.clone()));
        let mut session = Self {
            runtime,
            secret: link::load_secret().map_err(|error| format!("{error:#}")),
            shared,
            status: Arc::new(Mutex::new(State::Offline)),
            setup,
            updates,
            touched: Instant::now(),
            online: None,
            door: Some((stop, door)),
            returning: returning.then(|| (RETURNS, Instant::now())),
            caller,
            events,
            tray: None,
            keep_in_tray: load_switch(TRAY_SETTING),
            unseen: false,
            going_online: false,
            end: None,
        };
        session.show_in_tray();
        session
    }

    pub fn state(&self) -> State {
        self.status.lock().unwrap().clone()
    }

    pub fn address(&self) -> Option<Address> {
        let setup = self.setup.lock().unwrap();
        match &self.secret {
            Ok(secret) if setup.can_start() => Some(Address {
                host: setup.host.clone(),
                secret: secret.clone(),
            }),
            _ => None,
        }
    }

    pub fn go_online(&mut self, address: Address) {
        let _ = settings_file(ONLINE).map(|file| fs::write(file, ""));
        let before = self.online.take();
        let stop = CancellationToken::new();
        self.returning.get_or_insert((RETURNS, Instant::now()));
        let (shared, status) = (Arc::clone(&self.shared), Arc::clone(&self.status));
        *status.lock().unwrap() = State::Starting("Opening the tunnel");
        let stopped = stop.clone();
        let task = self.runtime.spawn(async move {
            // The old tunnel must be gone before a new one can open.
            if let Some((stop, task)) = before {
                stop.cancel();
                let _ = task.await;
            }
            link::run(address, shared, stopped, status).await;
        });
        self.online = Some((stop, task));
    }

    pub fn go_offline(&mut self) {
        let _ = settings_file(ONLINE).map(fs::remove_file);
        self.returning = None;
        if let Some((stop, _)) = &self.online {
            stop.cancel();
        }
    }

    /// Whether the link failed for now, and tries again by itself.
    pub fn is_returning(&self) -> bool {
        matches!(self.state(), State::Failed(_)) && self.returning.is_some()
    }

    /// The old link stops working, also while it is online.
    pub fn replace_link(&mut self) {
        self.secret = link::new_secret().map_err(|error| format!("{error:#}"));
        let connected = self.online.as_ref().is_some_and(|(_, t)| !t.is_finished());
        if let (true, Some(address)) = (connected, self.address()) {
            self.go_online(address);
        }
    }

    /// Whether closing the window leaves everything else running.
    pub fn stays_in_tray(&self) -> bool {
        (self.keep_in_tray || self.unseen) && self.tray.is_some()
    }

    pub fn keep_in_tray(&self) -> bool {
        self.keep_in_tray
    }

    /// Some Linux desktops have no tray. There, N4TSULINK would vanish with its link still open.
    pub fn has_tray(&self) -> bool {
        self.tray.is_some()
    }

    pub fn set_keep_in_tray(&mut self, keep: bool) -> Result<()> {
        self.keep_in_tray = keep;
        self.show_in_tray();
        save_switch(TRAY_SETTING, keep)
    }

    fn show_in_tray(&mut self) {
        if !(self.keep_in_tray || self.unseen) {
            self.tray = None;
        } else if self.tray.is_none() {
            let (look, caller) = (self.look(), Arc::clone(&self.caller));
            self.tray = Tray::new(self.runtime.handle(), look, caller);
        }
    }

    fn look(&self) -> Look {
        let (online, state, switch) = match self.state() {
            State::Offline => (false, "Offline", "Go online"),
            State::Starting(_) => (false, "Connecting", "Cancel"),
            State::NeedsApproval(_) => (false, "Needs you", "Cancel"),
            State::Online(_) => (true, "Online", "Go offline"),
            State::Failed(_) if self.returning.is_some() => (false, "Trying again", "Cancel"),
            State::Failed(_) => (false, "Could not stay online", "Go online"),
        };
        let update = match self.updates.state() {
            update::State::Installed(version) => Some(version),
            _ => None,
        };
        Look {
            online,
            state,
            switch,
            update,
        }
    }

    /// Ends the program. With `anew`, it starts again as those words say.
    pub fn quit(&mut self, anew: Option<Vec<&'static str>>) {
        self.end = Some(anew.unwrap_or_default());
    }

    pub fn is_ending(&self) -> bool {
        self.end.is_some()
    }

    /// Starts the installed update, and goes back to how things are now.
    pub fn restart(&mut self, window: Option<&'static str>) {
        let mut words = vec![window.unwrap_or("tray")];
        let online = self.online.as_ref().is_some_and(|(_, t)| !t.is_finished());
        if online {
            words.push("online");
        }
        self.quit(Some(words));
    }

    /// Does what the main thread was called for. Returns whether the window is wanted.
    /// `window` says how to open the window again, or nothing while there is none.
    pub fn attend(&mut self, window: Option<&'static str>) -> bool {
        let mut wanted = false;
        while let Ok(event) = self.events.try_recv() {
            wanted |= self.answer(event, window);
        }
        self.come_back();
        let look = self.look();
        if let Some(tray) = &mut self.tray {
            tray.show(look);
        }
        self.restart_unnoticed(window);
        if self.going_online {
            match self.state() {
                State::Starting(_) => {}
                State::Failed(_) if self.returning.is_some() => {}
                // The window shows what to do.
                State::NeedsApproval(_) | State::Failed(_) => {
                    self.going_online = false;
                    wanted = true;
                }
                _ => self.going_online = false,
            }
        }
        // Without a window, nobody could answer.
        wanted || (window.is_none() && self.shared.permissions.next().is_some())
    }

    /// Goes online again by itself. Tailscale and the network can be away for a while, such as
    /// after sign-in.
    fn come_back(&mut self) {
        let Some((tries, next)) = self.returning else {
            return;
        };
        if self.online.as_ref().is_some_and(|(_, t)| !t.is_finished()) {
            if matches!(self.state(), State::Online(_)) {
                self.returning = Some((RETURNS, Instant::now()));
            }
        } else if tries == 0 {
            self.returning = None;
        } else if Instant::now() >= next
            && let Some(address) = self.address()
        {
            self.go_online(address);
            self.returning = Some((tries - 1, Instant::now() + RETURN_AFTER));
        }
    }

    fn answer(&mut self, event: Event, window: Option<&'static str>) -> bool {
        match event {
            Event::Open => return true,
            Event::Switch if self.is_returning() => self.go_offline(),
            Event::Switch => match (self.state(), self.address()) {
                (State::Offline | State::Failed(_), Some(address)) => {
                    self.going_online = true;
                    self.go_online(address);
                }
                // The window shows what is left to set up.
                (State::Offline | State::Failed(_), None) => return true,
                _ => self.go_offline(),
            },
            Event::Restart => self.restart(window.map(|_| "window")),
            Event::Quit => self.quit(None),
            Event::Look => {}
        }
        false
    }

    /// Starts an installed update while nobody would notice.
    fn restart_unnoticed(&mut self, window: Option<&'static str>) {
        let after = update::rehearsal("IDLE")
            .and_then(|seconds| seconds.parse().ok())
            .map_or(RESTART_AFTER, Duration::from_secs);
        if matches!(self.updates.state(), update::State::Installed(_))
            && self.updates.is_automatic()
            // Someone who is away may need the link, so it never goes down by itself.
            && matches!(self.state(), State::Offline)
            && !self.is_ending()
            && (window.is_none() || self.touched.elapsed() >= after)
            && self.shared.idle().is_some_and(|idle| idle >= after)
        {
            self.restart(window);
        }
    }

    pub fn window_opened(&self, window: &egui::Context) {
        *self.caller.window.lock().unwrap() = Some(window.clone());
    }

    /// Waits without a window until one is wanted. Returns false if the program ends instead, or
    /// once `enough` says so.
    fn wait(&mut self, mut enough: impl FnMut(&mut Self) -> bool) -> bool {
        *self.caller.window.lock().unwrap() = None;
        loop {
            let wanted = self.attend(None);
            if self.is_ending() {
                return false;
            }
            if wanted {
                return true;
            }
            if enough(self) {
                return false;
            }
            if let Ok(event) = self.events.recv_timeout(Duration::from_secs(1))
                && self.answer(event, None)
            {
                return true;
            }
        }
    }

    /// Ends the tunnel, the bridge and every command that an app started.
    fn close(&mut self) {
        self.tray = None;
        let open: Vec<_> = [self.online.take(), self.door.take()]
            .into_iter()
            .flatten()
            .collect();
        for (stop, _) in &open {
            stop.cancel();
        }
        self.runtime.block_on(async {
            let closed = async {
                for (_, task) in open {
                    let _ = task.await;
                }
            };
            let _ = tokio::time::timeout(Duration::from_secs(5), closed).await;
        });
    }
}

/// Lets only one copy run for each user.
fn only_copy(folder: &Path, patient: bool) -> Result<Option<fs::File>> {
    fs::create_dir_all(folder)?;
    let file = folder.join(RUNNING);
    let mut options = fs::OpenOptions::new();
    let lock = options.read(true).write(true).create(true).truncate(false);
    let lock = lock
        .open(&file)
        .with_context(|| format!("Could not open {}", file.display()))?;
    // After an update, the old version may still be closing.
    for _ in 0..if patient { 100 } else { 1 } {
        match lock.try_lock() {
            Err(fs::TryLockError::WouldBlock) => {}
            // Some network drives have no locks, which is no reason not to start.
            Ok(()) | Err(fs::TryLockError::Error(_)) => {
                for call in [SHOW, QUIT] {
                    let _ = fs::remove_file(folder.join(call));
                }
                return Ok(Some(lock));
            }
        }
        if patient {
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    Ok(None)
}

/// Ends the copy that runs, and whatever else uses one of these `programs`, so that an installer
/// can change them. Returns whether a copy ran.
pub fn end_running(folder: &Path, programs: &[PathBuf]) -> Result<bool> {
    let ends_within = |seconds| -> Result<bool> {
        let until = Instant::now() + Duration::from_secs(seconds);
        loop {
            if only_copy(folder, false)?.is_some() {
                return Ok(true);
            }
            if Instant::now() >= until {
                return Ok(false);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    };
    let ran = !ends_within(0)?;
    if ran {
        let call = folder.join(QUIT);
        fs::write(&call, "")?;
        // Versions before 1.0.0 do not know the call, so they leave it there.
        if !ends_within(2)? && !call.exists() {
            ends_within(10)?;
        }
        let _ = fs::remove_file(call);
    }
    #[cfg(windows)]
    installed::end_users_of(&[&[folder.join(RUNNING)], programs].concat())?;
    #[cfg(not(windows))]
    let _ = programs;
    ensure!(
        ends_within(10)?,
        "N4TSULINK still runs. Quit it from its icon in the system tray"
    );
    Ok(ran)
}

/// Runs N4TSULINK until the user quits. `words` say that the computer started it at sign-in, or
/// how things were before an update.
pub fn run(runtime: Runtime, words: &[&str]) -> Result<()> {
    let has = |word| words.contains(&word);
    let (folder, at_sign_in) = (settings_file("")?, has(startup::WORD));
    let Some(lock) = only_copy(&folder, !words.is_empty() && !at_sign_in)? else {
        // The user wants to see the window of the copy that runs.
        if !at_sign_in {
            fs::write(folder.join(SHOW), "")?;
        }
        return Ok(());
    };
    let was_online = at_sign_in && folder.join(ONLINE).exists();
    let mut session = Session::new(runtime, has("online") || was_online);
    // Version 0.2.0 calls a minimized window by its name.
    let hidden = has("tray") || has("minimized");
    let mut open = !(hidden && session.stays_in_tray());
    let mut quietly = hidden || has("quiet");
    if at_sign_in {
        session.unseen = true;
        let until = Instant::now() + TRAY_AFTER;
        let called = session.wait(|session| {
            session.show_in_tray();
            session.tray.is_some() || Instant::now() >= until
        });
        // Without an icon, the window has to show that N4TSULINK runs.
        open = !session.is_ending() && (called || !session.stays_in_tray());
        quietly = !called;
    }
    loop {
        if open {
            session.unseen = false;
            app::open(&mut session, quietly)?;
            // A tray that was not there yet when N4TSULINK started may be there by now.
            session.show_in_tray();
        }
        // Closing the window on a question is a no, or the question would open it again.
        session.shared.permissions.refuse(|_| true);
        if session.is_ending() || !session.stays_in_tray() || !session.wait(|_| false) {
            break;
        }
        // From now on, the user opens it.
        (open, quietly) = (true, false);
    }
    session.close();
    let anew = session.end.take().unwrap_or_default();
    drop(session);
    drop(lock);
    if anew.is_empty() {
        Ok(())
    } else {
        update::restart(&anew)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_copy_runs() {
        let folder = std::env::temp_dir().join(format!("n4tsulink-copy-{}", std::process::id()));
        let first = only_copy(&folder, false).unwrap().unwrap();
        assert!(only_copy(&folder, false).unwrap().is_none());
        fs::write(folder.join(SHOW), "").unwrap();
        // After an update, the new version waits for the old one to end.
        let old = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(500));
            drop(first);
        });
        assert!(only_copy(&folder, true).unwrap().is_some());
        assert!(!folder.join(SHOW).exists(), "an old call is forgotten");
        old.join().unwrap();
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn an_installer_can_end_the_copy_that_runs() {
        let folder = std::env::temp_dir().join(format!("n4tsulink-end-{}", std::process::id()));
        assert!(!end_running(&folder, &[]).unwrap());
        let copy = only_copy(&folder, false).unwrap().unwrap();
        let call = folder.join(QUIT);
        let running = std::thread::spawn(move || {
            while fs::remove_file(&call).is_err() {
                std::thread::sleep(Duration::from_millis(10));
            }
            // It has to close its tunnel first.
            std::thread::sleep(Duration::from_millis(2500));
            drop(copy);
        });
        assert!(end_running(&folder, &[]).unwrap());
        assert!(running.is_finished());
        assert!(!end_running(&folder, &[]).unwrap());
        assert!(!folder.join(QUIT).exists(), "the next copy must stay open");
        fs::remove_dir_all(folder).unwrap();
    }
}
