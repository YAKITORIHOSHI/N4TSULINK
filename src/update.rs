//! Keeps N4TSULINK up to date from this project's own releases on GitHub.
//!
//! The new file replaces the old one while the old one still runs, so nothing is interrupted.
//! Whoever opens N4TSULINK next gets the new version.

use std::{
    fs,
    io::Write as _,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Mutex, OnceLock},
    time::Duration,
};

use anyhow::{Context as _, Result, bail, ensure};
use reqwest::{Client, Response, Url, redirect::Policy};
use ring::digest;
use serde::Deserialize;
use tokio::{process::Command, sync::Notify, time::sleep};

use crate::link::{load_switch, save_switch};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const RELEASES_PAGE: &str = "https://github.com/YAKITORIHOSHI/N4TSULINK/releases/latest";
const LATEST: &str = "https://api.github.com/repos/YAKITORIHOSHI/N4TSULINK/releases/latest";
const DOWNLOADS: &str = "https://github.com/YAKITORIHOSHI/N4TSULINK/releases/download/";
const LARGEST: u64 = 500_000_000;
const EVERY: Duration = Duration::from_secs(6 * 60 * 60);
const SETTING: &str = "updates";

/// Development builds can rehearse an update against a server on this computer.
pub fn rehearsal(name: &str) -> Option<String> {
    if cfg!(debug_assertions) {
        std::env::var(format!("N4TSULINK_REHEARSAL_{name}")).ok()
    } else {
        None
    }
}

/// Where this program started. Once it is replaced, Linux reports another path.
pub fn executable() -> &'static Path {
    static EXECUTABLE: OnceLock<PathBuf> = OnceLock::new();
    EXECUTABLE.get_or_init(|| std::env::current_exe().unwrap_or_default())
}

#[derive(Clone, Default, PartialEq)]
pub enum State {
    #[default]
    Idle,
    Checking,
    Newest,
    /// The version, and how much of it is here in percent.
    Downloading(String, u64),
    /// It runs the next time that N4TSULINK starts.
    Installed(String),
    /// The Linux package belongs to root, so the user has to type a password.
    NeedsPassword(String),
    /// This copy cannot replace itself, for this reason.
    ByHand(String, String),
    Failed(String),
}

#[derive(Debug, PartialEq)]
enum Way {
    File(&'static str),
    Package,
    None(String),
}

fn way(executable: &Path) -> Way {
    if executable
        .ancestors()
        .any(|folder| folder.join("CACHEDIR.TAG").exists())
    {
        return Way::None("This is a development build.".into());
    }
    let system = (std::env::consts::OS, std::env::consts::ARCH);
    if system == ("linux", "x86_64")
        && executable == Path::new("/usr/bin/n4tsulink")
        && Path::new("/var/lib/dpkg/info/n4tsulink.list").exists()
    {
        return Way::Package;
    }
    let name = match system {
        ("linux", "x86_64") => "N4TSULINK-linux-x64",
        ("windows", "x86_64") => "N4TSULINK-windows-x64.exe",
        _ => return Way::None("There are no ready files for this kind of computer.".into()),
    };
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(beside(executable, "check"))
    {
        Ok(_) => {
            let _ = fs::remove_file(beside(executable, "check"));
            Way::File(name)
        }
        Err(_) => Way::None("N4TSULINK may not change the folder that it is in.".into()),
    }
}

/// Another file in the folder of the program. The process makes it unique.
fn beside(executable: &Path, what: &str) -> PathBuf {
    let name = format!("n4tsulink-{what}-{}", std::process::id());
    executable.with_file_name(name + std::env::consts::EXE_SUFFIX)
}

/// Windows can rename a running program, but not delete it.
fn leftover(executable: &Path) -> PathBuf {
    let mut name = executable.as_os_str().to_owned();
    name.push(".old");
    name.into()
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    name: Option<String>,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    size: u64,
    /// What GitHub computed when the file was uploaded, as "sha256:" and hex digits.
    digest: Option<String>,
    browser_download_url: String,
}

impl Release {
    /// The tag names the version. If it is only a word such as "latest", the title does.
    fn version(&self) -> Result<&str> {
        let title = self.name.as_deref().unwrap_or_default().split_whitespace();
        std::iter::once(self.tag_name.trim_start_matches('v'))
            .chain(title)
            .find(|word| parse(word).is_some())
            .context("The newest release has no usable version")
    }

    fn asset(&self, name: &str) -> Result<&Asset> {
        let asset = self.assets.iter().find(|asset| asset.name == name);
        asset.with_context(|| format!("The release has no {name}"))
    }
}

impl Asset {
    fn digest(&self) -> Result<&str> {
        let digest = self
            .digest
            .as_deref()
            .and_then(|digest| digest.strip_prefix("sha256:"));
        digest.with_context(|| format!("GitHub gives no checksum for {}", self.name))
    }
}

fn parse(version: &str) -> Option<[u32; 3]> {
    let mut parts = version.split('.').map(|part| {
        let digits = !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
        digits.then(|| part.parse().ok()).flatten()
    });
    let numbers = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(numbers)
}

/// GitHub hands downloads to its own file host, and nowhere else.
fn is_github(url: &Url) -> bool {
    url.scheme() == "https"
        && url.host_str().is_some_and(|host| {
            host == "github.com"
                || host == "api.github.com"
                || host.ends_with(".githubusercontent.com")
        })
}

fn client() -> Result<Client> {
    let rehearsing = rehearsal("SERVER").is_some();
    let redirect = Policy::custom(|attempt| {
        if attempt.previous().len() < 5 && is_github(attempt.url()) {
            attempt.follow()
        } else {
            attempt.error("the download left GitHub")
        }
    });
    Ok(Client::builder()
        .user_agent("n4tsulink")
        .https_only(!rehearsing)
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(45))
        .redirect(redirect)
        .build()?)
}

async fn get(url: &str) -> Result<Response> {
    let reply = client()?
        .get(url)
        .send()
        .await
        .context("Could not reach GitHub")?;
    let status = reply.status();
    ensure!(status.is_success(), "GitHub answered with {status}");
    Ok(reply)
}

async fn newest() -> Result<Release> {
    let server = rehearsal("SERVER").map(|server| server + "/latest");
    let mut reply = get(server.as_deref().unwrap_or(LATEST)).await?;
    let mut text = Vec::new();
    while let Some(part) = reply.chunk().await? {
        text.extend_from_slice(&part);
        ensure!(text.len() < 4_000_000, "GitHub's answer is too long");
    }
    serde_json::from_slice(&text).context("GitHub's answer makes no sense")
}

fn hex(digest: &digest::Digest) -> String {
    digest
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn digest_of(file: &Path) -> std::io::Result<String> {
    Ok(hex(&digest::digest(&digest::SHA256, &fs::read(file)?)))
}

/// Saves a file of the release only if it is exactly what GitHub has.
async fn download(asset: &Asset, to: &Path, progress: impl Fn(u64)) -> Result<()> {
    let expected = asset.digest()?;
    let url = &asset.browser_download_url;
    ensure!(
        url.starts_with(DOWNLOADS) || rehearsal("SERVER").is_some_and(|own| url.starts_with(&own)),
        "The file is not in N4TSULINK's own releases"
    );
    ensure!(asset.size <= LARGEST, "The file is far too large");
    let mut reply = get(url).await?;
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o700);
    let mut file = options.open(to)?;
    let mut context = digest::Context::new(&digest::SHA256);
    let mut size = 0;
    while let Some(part) = reply.chunk().await.context("The download stopped")? {
        size += part.len() as u64;
        ensure!(size <= asset.size, "The file is larger than GitHub says");
        context.update(&part);
        file.write_all(&part)?;
        progress(size * 100 / asset.size.max(1));
    }
    file.sync_all()?;
    ensure!(
        hex(&context.finish()).eq_ignore_ascii_case(expected),
        "The file is not the one that GitHub has, so it was deleted"
    );
    Ok(())
}

/// Tries the new program, then puts it in the place of the old one.
async fn replace(new: &Path, executable: &Path, version: &str) -> Result<()> {
    #[cfg(unix)]
    fs::set_permissions(new, fs::metadata(executable)?.permissions())?;
    let mut command = Command::new(new);
    command
        .arg("--version")
        .stdin(Stdio::null())
        .kill_on_drop(true);
    let tried = async {
        loop {
            match command.output().await {
                // Another program that starts right now can hold the new file open for a moment.
                Err(error) if error.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                    sleep(Duration::from_millis(50)).await;
                }
                tried => return tried,
            }
        }
    };
    let tried = tokio::time::timeout(Duration::from_secs(60), tried)
        .await
        .context("The new version does not answer on this computer")?
        .context("The new version does not start on this computer")?;
    ensure!(
        String::from_utf8_lossy(&tried.stdout).trim() == format!("n4tsulink {version}"),
        "The new version does not start on this computer"
    );
    if cfg!(unix) {
        return fs::rename(new, executable).context("Could not replace N4TSULINK");
    }
    let old = leftover(executable);
    let _ = fs::remove_file(&old);
    fs::rename(executable, &old).context("Could not replace N4TSULINK")?;
    // Virus scanners can hold a new program for a few seconds.
    let mut moved = fs::rename(new, executable);
    for _ in 0..20 {
        if moved.is_ok() {
            break;
        }
        sleep(Duration::from_millis(500)).await;
        moved = fs::rename(new, executable);
    }
    if moved.is_err() {
        fs::rename(&old, executable).context("Could not put N4TSULINK back")?;
    }
    moved.context("Could not replace N4TSULINK")
}

/// Starts the program anew, which by now can be another version. Ends this one on Linux.
/// `words` tell it how things were.
pub fn restart(words: &[&str]) -> Result<()> {
    let mut command = std::process::Command::new(executable());
    command.arg("resume").args(words);
    #[cfg(unix)]
    let error = Some(std::os::unix::process::CommandExt::exec(&mut command));
    #[cfg(windows)]
    let error = command.spawn().err();
    match error {
        Some(error) => Err(error).context("Could not start N4TSULINK again"),
        None => Ok(()),
    }
}

/// Removes what an update had to leave behind.
pub async fn clean_up() {
    let old = leftover(executable());
    // The old version can take a moment to end.
    for _ in 0..20 {
        match fs::remove_file(&old) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                sleep(Duration::from_millis(500)).await;
            }
            _ => return,
        }
    }
}

pub struct Updates {
    automatic: Mutex<bool>,
    asked: Notify,
    state: Mutex<State>,
}

impl Updates {
    pub fn load() -> Self {
        Self {
            automatic: Mutex::new(load_switch(SETTING)),
            asked: Notify::new(),
            state: Mutex::default(),
        }
    }

    pub fn state(&self) -> State {
        self.state.lock().unwrap().clone()
    }

    pub fn is_automatic(&self) -> bool {
        *self.automatic.lock().unwrap()
    }

    pub fn switch(&self, automatic: bool) -> Result<()> {
        *self.automatic.lock().unwrap() = automatic;
        if automatic {
            self.asked.notify_one();
        }
        save_switch(SETTING, automatic)
    }

    pub fn check_now(&self) {
        self.asked.notify_one();
    }

    fn set(&self, state: State) {
        *self.state.lock().unwrap() = state;
    }

    /// Looks for a new version every few hours, or when asked.
    pub async fn keep_current(&self) {
        clean_up().await;
        let mut asked = false;
        loop {
            let mut pause = EVERY;
            if asked || self.is_automatic() {
                self.update().await;
                if matches!(self.state(), State::Failed(_)) {
                    pause = Duration::from_secs(20 * 60);
                }
            }
            asked = tokio::select! {
                () = self.asked.notified() => true,
                () = sleep(pause) => false,
            };
        }
    }

    /// Installs the newest version if it can, and says how it went.
    pub async fn update(&self) {
        let before = self.state();
        if !matches!(before, State::Installed(_) | State::NeedsPassword(_)) {
            self.set(State::Checking);
        }
        let state = match self.try_to_update().await {
            Ok(state) => state,
            // It stays installed, whether or not a later look finds GitHub.
            Err(_) if matches!(before, State::Installed(_) | State::NeedsPassword(_)) => before,
            Err(error) => State::Failed(format!("{error}.")),
        };
        self.set(state);
    }

    async fn try_to_update(&self) -> Result<State> {
        let release = newest().await?;
        let version = release.version()?.to_owned();
        let current = rehearsal("VERSION").unwrap_or(VERSION.into());
        if parse(&version) <= parse(&current) {
            return Ok(State::Newest);
        }
        let show = |percent| self.set(State::Downloading(version.clone(), percent));
        let executable = executable();
        let name = match way(executable) {
            Way::File(name) => name,
            Way::Package if is_root() => {
                install_package(release.asset("N4TSULINK-linux-x64.deb")?, show).await?;
                return Ok(State::Installed(version));
            }
            Way::Package => return Ok(State::NeedsPassword(version)),
            Way::None(reason) => return Ok(State::ByHand(version, reason)),
        };
        let asset = release.asset(name)?;
        // Another copy of N4TSULINK may have been faster.
        if digest_of(executable).is_ok_and(|digest| asset.digest().is_ok_and(|new| new == digest)) {
            return Ok(State::Installed(version));
        }
        let new = beside(executable, "update");
        let _ = fs::remove_file(&new);
        let result = async {
            download(asset, &new, show).await?;
            replace(&new, executable, &version).await
        };
        let result = result.await;
        let _ = fs::remove_file(&new);
        result.map(|()| State::Installed(version))
    }

    /// Lets the system ask for the user's password and install the package.
    pub async fn install_with_password(&self) {
        let State::NeedsPassword(version) = self.state() else {
            return;
        };
        self.set(State::Downloading(version.clone(), 0));
        // The whole update runs as root, so that nothing of the user's can change it on the way.
        let result = Command::new("pkexec")
            .arg(executable())
            .arg("update")
            .stdin(Stdio::null())
            .output()
            .await;
        self.set(match result {
            Ok(output) if output.status.success() => State::Installed(version),
            // The user closed the question.
            Ok(output) if output.status.code() == Some(126) => State::NeedsPassword(version),
            Ok(output) => {
                let said = String::from_utf8_lossy(&output.stderr);
                let last = said.lines().last().unwrap_or_default();
                State::Failed(format!("{last} You can run this in a terminal: {BY_COMMAND}"))
            }
            Err(_) => State::Failed(format!(
                "This system cannot ask for your password in a window. Run this in a terminal: {BY_COMMAND}"
            )),
        });
    }
}

pub const BY_COMMAND: &str = "sudo n4tsulink update";

fn is_root() -> bool {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt as _;
        fs::metadata("/proc/self").is_ok_and(|this| this.uid() == 0)
    }
    #[cfg(not(target_os = "linux"))]
    false
}

/// Runs as root.
async fn install_package(asset: &Asset, progress: impl Fn(u64)) -> Result<()> {
    // Only root can write in /run, so the file stays what it was when it was checked.
    let folder = Path::new("/run/n4tsulink-update");
    let _ = fs::remove_dir_all(folder);
    fs::create_dir(folder).context("Could not prepare the update")?;
    let file = folder.join("n4tsulink.deb");
    let result = async {
        download(asset, &file, progress).await?;
        let installed = Command::new("apt-get")
            .args(["install", "-y", "-o", "DPkg::Lock::Timeout=120"])
            .arg(&file)
            .env("DEBIAN_FRONTEND", "noninteractive")
            .stdin(Stdio::null())
            .status()
            .await
            .context("Could not start apt-get")?;
        if !installed.success() {
            bail!("apt-get could not install the package");
        }
        Ok(())
    };
    let result = result.await;
    let _ = fs::remove_dir_all(folder);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_as_numbers() {
        assert!(parse("0.10.0") > parse("0.9.9"));
        assert!(parse("1.0.0") > parse("0.99.99"));
        for bad in [
            "",
            "1",
            "1.2",
            "1.2.3.4",
            "1.2.x",
            "1.2.-3",
            "1..3",
            "../../x",
            "1.2.3-beta",
        ] {
            assert_eq!(parse(bad), None, "{bad}");
        }
        assert!(parse(VERSION).is_some());
    }

    #[test]
    fn a_release_names_its_version() {
        for (tag, name, version) in [
            ("v1.0.0", "N4TSULINK 1.0.0", Some("1.0.0")),
            ("v0.3.0", "N4TSULINK 0.3.0 BETA", Some("0.3.0")),
            ("latest", "N4TSULINK 0.3.0 BETA", Some("0.3.0")),
            ("v0.3.0", "", Some("0.3.0")),
            ("latest", "N4TSULINK", None),
        ] {
            let release = serde_json::json!({"tag_name": tag, "name": name, "assets": []});
            let release: Release = serde_json::from_value(release).unwrap();
            assert_eq!(release.version().ok(), version, "{tag} {name}");
        }
    }

    #[test]
    fn downloads_stay_on_github() {
        for (url, allowed) in [
            ("https://github.com/a", true),
            ("https://release-assets.githubusercontent.com/a", true),
            ("http://github.com/a", false),
            ("https://github.com.example.org/a", false),
            ("https://evilgithubusercontent.com/a", false),
            ("https://example.org/github.com", false),
        ] {
            assert_eq!(is_github(&Url::parse(url).unwrap()), allowed, "{url}");
        }
    }

    #[test]
    fn development_builds_do_not_replace_themselves() {
        assert!(matches!(way(executable()), Way::None(_)));
    }
}
