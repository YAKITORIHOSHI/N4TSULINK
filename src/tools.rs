//! What a connected app can do on this computer.

use std::{
    collections::{BTreeMap, VecDeque},
    fs,
    io::Read as _,
    path::Path,
    process::{ExitStatus, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use process_wrap::tokio::*;
use rmcp::{
    ErrorData, RoleServer, ServerHandler,
    handler::server::{router::tool::ToolRouter, tool::ToolCallContext, wrapper::Parameters},
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
        JsonObject, ServerCapabilities, ServerConfig,
    },
    schemars,
    service::RequestContext,
    tool, tool_handler, tool_router,
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncRead, AsyncReadExt as _, AsyncWriteExt as _},
    process::{ChildStdin, Command},
    sync::watch,
    time::timeout,
};
use tokio_util::sync::CancellationToken;

use crate::{
    bridge::{Bridge, Visitor},
    folders::{Folders, home, resolve},
    link::{load_switch, random_hex, settings_file},
    permissions::{Kind, Permissions, Rules},
};

/// Unread output kept for each command. The oldest is dropped first.
const OUTPUT_LIMIT: usize = 50_000;
const READ_LIMIT: u64 = 10_000_000;
/// Many apps give up on a tool call after 60 seconds.
const LONGEST_WAIT: u64 = 50;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

type Reply = Result<String, String>;

/// Where a call came from or went to, if another device takes part.
pub enum Via {
    From(String),
    On(String),
}

pub struct Activity {
    pub at: Instant,
    pub tool: String,
    pub detail: String,
    pub refused: bool,
    pub via: Option<Via>,
}

/// State shared by every connection, because some apps connect again for each call.
#[derive(Default)]
pub struct Shared {
    pub permissions: Permissions,
    pub bridge: Arc<Bridge>,
    pub folders: Folders,
    pub activity: Mutex<VecDeque<Activity>>,
    /// Print each call, for use without a window.
    echo: bool,
    commands: Mutex<BTreeMap<u64, Arc<Running>>>,
    next_id: AtomicU64,
    /// Calls under way, and when the last one ended.
    calls: Mutex<(usize, Option<Instant>)>,
}

/// Counts a call for as long as it takes, however it ends.
struct Call<'a>(&'a Shared);

impl<'a> Call<'a> {
    fn new(shared: &'a Shared) -> Self {
        shared.calls.lock().unwrap().0 += 1;
        Self(shared)
    }
}

impl Drop for Call<'_> {
    fn drop(&mut self) {
        let mut calls = self.0.calls.lock().unwrap();
        *calls = (calls.0 - 1, Some(Instant::now()));
    }
}

impl Shared {
    /// With everything as the user has set it.
    pub fn load(echo: bool) -> Self {
        let bridge = load_switch(crate::bridge::SETTING);
        Self::new(Rules::load(), Folders::load(), bridge, echo)
    }

    /// `echo` prints each call, for use without a window.
    pub fn new(rules: Rules, folders: Folders, bridge: bool, echo: bool) -> Self {
        // Each device counts from somewhere else, so that an app that names the wrong one does not
        // reach another command there.
        let first = random_hex::<2>()
            .ok()
            .and_then(|hex| u64::from_str_radix(&hex, 16).ok());
        Self {
            permissions: Permissions::new(rules),
            folders,
            bridge: Arc::new(Bridge::new(bridge)),
            echo,
            next_id: AtomicU64::new(first.unwrap_or_default()),
            ..Self::default()
        }
    }

    #[cfg(test)]
    pub fn allowing_all() -> Self {
        let mut rules = Rules::default();
        for kind in Kind::ALL {
            rules.set(kind, crate::permissions::Rule::Allow);
        }
        Self::new(rules, Folders::default(), true, false)
    }

    /// How long no app has used this computer. None while a call or a command runs.
    pub fn idle(&self) -> Option<Duration> {
        let running = |command: &Arc<Running>| command.exit.borrow().is_none();
        if self.commands.lock().unwrap().values().any(running) {
            return None;
        }
        match *self.calls.lock().unwrap() {
            (0, last) => Some(last.map_or(Duration::MAX, |last| last.elapsed())),
            _ => None,
        }
    }

    fn log(&self, tool: &str, detail: &str, refused: bool, via: Option<Via>) {
        if self.echo {
            let refused = if refused { "refused  " } else { "" };
            let via = match &via {
                Some(Via::From(device)) => format!(" from {device}"),
                Some(Via::On(device)) => format!(" on {device}"),
                None => String::new(),
            };
            eprintln!(
                "{refused}{tool}{via}  {}",
                detail.lines().next().unwrap_or_default()
            );
        }
        let mut activity = self.activity.lock().unwrap();
        activity.truncate(99);
        activity.push_front(Activity {
            at: Instant::now(),
            tool: tool.to_owned(),
            detail: detail.to_owned(),
            refused,
            via,
        });
    }

    fn command(&self, id: u64) -> Result<Arc<Running>, String> {
        let commands = self.commands.lock().unwrap();
        commands.get(&id).cloned().ok_or_else(|| {
            format!("There is no command {id} here. It may have finished already, or run on another device; see list_commands.")
        })
    }

    /// Ends the questions and commands of apps that came in one way: from a device, or, for
    /// `None`, through this computer's own link.
    pub async fn end(&self, gone: impl Fn(Option<&Visitor>) -> bool) {
        self.permissions.refuse(&gone);
        let commands: BTreeMap<_, _> = {
            let mut commands = self.commands.lock().unwrap();
            commands
                .extract_if(.., |_, command| gone(command.from.as_ref()))
                .collect()
        };
        for command in commands.values() {
            command.stop.cancel();
        }
        for command in commands.values() {
            command.finished(Duration::from_secs(3)).await;
        }
    }

    /// Ends what the apps of this computer's own link do, here and on other devices.
    pub async fn end_own(&self) {
        tokio::join!(self.end(|from| from.is_none()), self.bridge.leave());
    }
}

struct Running {
    text: String,
    from: Option<Visitor>,
    started: Instant,
    output: Mutex<Output>,
    exit: watch::Sender<Option<String>>,
    stdin: tokio::sync::Mutex<Option<ChildStdin>>,
    stop: CancellationToken,
}

impl Running {
    async fn finished(&self, wait: Duration) -> Option<String> {
        let mut exit = self.exit.subscribe();
        let _ = timeout(wait, exit.wait_for(Option::is_some)).await;
        exit.borrow().clone()
    }
}

#[derive(Default)]
struct Output {
    unread: Vec<u8>,
    dropped: usize,
}

impl Output {
    fn push(&mut self, bytes: &[u8]) {
        self.unread.extend_from_slice(bytes);
        let extra = self.unread.len().saturating_sub(OUTPUT_LIMIT);
        self.unread.drain(..extra);
        self.dropped += extra;
    }

    fn take(&mut self, finished: bool) -> String {
        // A character can still be half written while the command runs.
        let end = match std::str::from_utf8(&self.unread) {
            Err(error) if !finished && error.error_len().is_none() => error.valid_up_to(),
            _ => self.unread.len(),
        };
        let bytes: Vec<u8> = self.unread.drain(..end).collect();
        let text = String::from_utf8_lossy(&bytes);
        match std::mem::take(&mut self.dropped) {
            0 => text.into_owned(),
            dropped => format!("[{dropped} earlier bytes left out]\n{text}"),
        }
    }
}

async fn collect(mut from: impl AsyncRead + Unpin, command: Arc<Running>) {
    let mut buffer = [0; 8192];
    while let Ok(count @ 1..) = from.read(&mut buffer).await {
        command.output.lock().unwrap().push(&buffer[..count]);
    }
}

/// A child process without a console window whose whole process tree ends with it.
pub fn contained(command: Command) -> CommandWrap {
    let mut command = CommandWrap::from(command);
    command.wrap(KillOnDrop);
    #[cfg(unix)]
    command.wrap(ProcessGroup::leader());
    #[cfg(windows)]
    command
        .wrap(CreationFlags(CREATE_NO_WINDOW))
        .wrap(JobObject);
    command
}

#[cfg(unix)]
fn shell() -> String {
    std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into())
}

#[cfg(windows)]
fn shell() -> String {
    "powershell.exe".into()
}

#[cfg(unix)]
fn shell_command(text: &str) -> Command {
    let mut command = Command::new(shell());
    // A login shell, so tools that the user's profile adds to PATH are found.
    command.args(["-lc", text]);
    command
}

#[cfg(windows)]
fn shell_command(text: &str) -> Command {
    let script = format!(
        "$ProgressPreference='SilentlyContinue'; [Console]::OutputEncoding=[Text.UTF8Encoding]::new($false)\n{text}\nexit $(if ($?) {{0}} elseif ($LASTEXITCODE) {{$LASTEXITCODE}} else {{1}})"
    );
    let mut command = Command::new(shell());
    // Not encoded, because PowerShell would then wrap its error messages in XML.
    command.args([
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-OutputFormat",
        "Text",
        "-Command",
        &script,
    ]);
    command
}

fn ending(status: std::io::Result<ExitStatus>) -> String {
    match status {
        Ok(status) => match status.code() {
            Some(code) => format!("Exit code {code}"),
            None => format!("Ended by {status}"),
        },
        Err(error) => format!("Lost track of the command: {error}"),
    }
}

/// A path for the user to judge. If a link leads somewhere else, it shows where.
fn shown(path: &Path) -> String {
    let real = path.canonicalize().or_else(|_| {
        let folder = path.parent().unwrap_or(path).canonicalize()?;
        Ok::<_, std::io::Error>(folder.join(path.file_name().unwrap_or_default()))
    });
    let path = path.display().to_string();
    let text = match real.map(|real| real.display().to_string()) {
        Ok(real) if real.trim_start_matches(r"\\?\") != path => {
            format!("{path} (really {})", real.trim_start_matches(r"\\?\"))
        }
        _ => path,
    };
    text.replace('\n', "\\n")
}

/// Whoever may change files must not use that to change the permissions themselves.
fn keep_own_settings(path: &Path) -> Result<(), String> {
    let own = settings_file("").map_err(|error| error.to_string())?;
    fs::create_dir_all(&own).map_err(failure(&own))?;
    if is_inside(path, &own) {
        return Err("Only the user can change N4TSULINK's own settings.".into());
    }
    Ok(())
}

fn is_inside(path: &Path, folder: &Path) -> bool {
    let Ok(folder) = folder.canonicalize() else {
        return false;
    };
    path.ancestors()
        .any(|part| part.canonicalize().is_ok_and(|real| real == folder))
}

fn failure(path: &Path) -> impl Fn(std::io::Error) -> String {
    move |error| format!("{}: {error}", path.display())
}

#[derive(Deserialize, schemars::JsonSchema)]
struct RunCommand {
    /// The command, written for the shell that computer_info reports.
    command: String,
    /// Folder to run it in, such as the project folder that you work in. The home folder when left out.
    folder: Option<String>,
    /// Seconds to wait for it to finish, up to 50. The default is 20.
    wait_seconds: Option<u64>,
    /// Keep its input open for send_input. Leave out for ordinary commands.
    #[serde(default)]
    interactive: bool,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct ReadOutput {
    /// The id that run_command returned.
    id: u64,
    /// Seconds to wait for it to finish, up to 50. The default is 10.
    wait_seconds: Option<u64>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct SendInput {
    /// The id that run_command returned.
    id: u64,
    /// Text to type. Include "\n" to press Enter.
    text: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct CommandId {
    /// The id that run_command returned.
    id: u64,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct ReadFile {
    /// Absolute path, or one that begins in the home folder.
    path: String,
    /// First line to read, counted from 1.
    first_line: Option<usize>,
    /// How many lines to read. The default is 2000.
    lines: Option<usize>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct WriteFile {
    /// Absolute path, or one that begins in the home folder.
    path: String,
    /// The complete new content.
    content: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct EditFile {
    /// Absolute path, or one that begins in the home folder.
    path: String,
    /// The exact text to replace. It must occur once, unless replace_all is set.
    old_text: String,
    /// The text to put in its place.
    new_text: String,
    /// Replace every occurrence.
    #[serde(default)]
    replace_all: bool,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct ListFolder {
    /// Absolute path, or one that begins in the home folder.
    path: String,
}

#[derive(Clone)]
pub struct Computer {
    shared: Arc<Shared>,
    /// The device that passes the calls on, or none for this computer's own link.
    from: Option<Visitor>,
}

impl Computer {
    pub fn new(shared: Arc<Shared>) -> Self {
        Self { shared, from: None }
    }

    pub fn visited_by(shared: Arc<Shared>, visitor: Visitor) -> Self {
        let from = Some(visitor);
        Self { shared, from }
    }

    /// Checks the user's permission, and lists the call under Activity either way.
    /// `request` is what the user gets to see when asked.
    async fn permit(
        &self,
        tool: &str,
        kind: Kind,
        detail: &str,
        request: &str,
    ) -> Result<(), String> {
        let permissions = &self.shared.permissions;
        let answer = permissions.check(kind, request, self.from.as_ref()).await;
        self.log(tool, detail, answer.is_err());
        answer
    }

    fn record(&self, tool: &str, detail: &str) {
        self.log(tool, detail, false);
    }

    fn log(&self, tool: &str, detail: &str, refused: bool) {
        let device = self.from.as_ref().map(|from| from.device.clone());
        self.shared
            .log(tool, detail, refused, device.map(Via::From));
    }

    /// Runs a tool on the device that the app named, or returns none if that is this computer.
    async fn elsewhere(
        &self,
        name: &str,
        tool: &str,
        arguments: &JsonObject,
    ) -> Result<Option<CallToolResult>, ErrorData> {
        let bridge = &self.shared.bridge;
        let problem = |text: String| Some(CallToolResult::error(vec![ContentBlock::text(text)]));
        let (own, device) = match bridge.find(name).await {
            Ok(Some(found)) => found,
            Ok(None) => return Ok(None),
            Err(reason) => return Ok(problem(reason)),
        };
        let detail = ["command", "path", "text"]
            .iter()
            .find_map(|key| arguments.get(*key)?.as_str())
            .unwrap_or_default();
        let via = Via::On(device.name.clone());
        self.shared.log(tool, detail, false, Some(via));
        let result = bridge.call(own, &device, tool, arguments.clone()).await?;
        Ok(result.map_or_else(problem, Some))
    }
}

/// The tools, each with a way to choose the device.
fn tools() -> ToolRouter<Computer> {
    let mut router = Computer::tool_router();
    for (name, route) in &mut router.map {
        if name == "list_devices" {
            continue;
        }
        let schema = Arc::make_mut(&mut route.attr.input_schema);
        let properties = schema.entry("properties").or_insert_with(|| json!({}));
        properties["device"] = json!({
            "type": "string",
            "description": "Which of the user's devices to use, by its name in list_devices. Leave it out to use the computer that this link belongs to."
        });
    }
    router
}

#[tool_router]
impl Computer {
    #[tool(
        description = "List the user's devices that this link reaches, and which of them can be used now. Every other tool takes one of these names as its device.",
        annotations(title = "List devices", read_only_hint = true, open_world_hint = false)
    )]
    async fn list_devices(&self) -> String {
        self.record("list_devices", "");
        self.shared.bridge.list(&self.shared.folders).await
    }

    #[tool(
        description = "Get this computer's name, operating system, processor type and shell, and the project folders that the user wants you to work in. Call this first.",
        annotations(
            title = "Computer info",
            read_only_hint = true,
            open_world_hint = false
        )
    )]
    async fn computer_info(&self) -> String {
        self.record("computer_info", "");
        let mut info = format!(
            "Name: {}\nSystem: {}\nProcessor: {}\nShell: {}\nHome folder: {}\nProject folders:",
            computer_name(),
            system_name(),
            std::env::consts::ARCH,
            shell(),
            home().display()
        );
        let found = self.shared.folders.found().await;
        for (folder, there) in &found {
            let missing = if *there {
                ""
            } else {
                ", which is not there now"
            };
            info.push_str(&format!("\n- {folder}{missing}"));
        }
        if found.is_empty() {
            info.push_str(" none in use");
        }
        info + "\n" + &self.shared.folders.advice()
    }

    #[tool(
        description = "Run a shell command on this computer. Returns its output and exit code. A command that is still running after wait_seconds keeps going, and returns an id for read_output, send_input and stop_command.",
        annotations(
            title = "Run command",
            read_only_hint = false,
            destructive_hint = true,
            open_world_hint = true
        )
    )]
    async fn run_command(&self, Parameters(request): Parameters<RunCommand>) -> Reply {
        let asked = Instant::now();
        let folder = resolve(request.folder.as_deref().unwrap_or_default());
        // The folder comes first, so that a command cannot end with a false one.
        let question = format!("In {}:\n\n{}", shown(&folder), request.command);
        self.permit("run_command", Kind::Run, &request.command, &question)
            .await?;
        if !folder.is_dir() {
            return Err(format!("{} is not a folder", folder.display()));
        }
        let mut command = shell_command(&request.command);
        command
            .current_dir(folder)
            .stdin(if request.interactive {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = contained(command)
            .spawn()
            .map_err(|error| format!("Could not start {}: {error}", shell()))?;
        let running = Arc::new(Running {
            text: request.command,
            from: self.from.clone(),
            started: Instant::now(),
            output: Mutex::default(),
            exit: watch::channel(None).0,
            stdin: tokio::sync::Mutex::new(child.stdin().take()),
            stop: CancellationToken::new(),
        });
        let stdout = child.stdout().take().expect("stdout is piped");
        let stderr = child.stderr().take().expect("stderr is piped");
        let stdout = tokio::spawn(collect(stdout, Arc::clone(&running)));
        let stderr = tokio::spawn(collect(stderr, Arc::clone(&running)));
        let id = self.shared.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        self.shared
            .commands
            .lock()
            .unwrap()
            .insert(id, Arc::clone(&running));
        let watched = Arc::clone(&running);
        tokio::spawn(async move {
            let status = tokio::select! {
                status = child.wait() => status,
                () = watched.stop.cancelled() => {
                    let _ = child.start_kill();
                    child.wait().await
                }
            };
            // Something the command left behind can hold its output open, so do not wait for long.
            let _ = timeout(Duration::from_millis(500), async {
                let _ = tokio::join!(stdout, stderr);
            })
            .await;
            watched.exit.send_replace(Some(ending(status)));
        });
        // Waiting for the user counts too, or the app could give up on the call.
        let left = LONGEST_WAIT.saturating_sub(asked.elapsed().as_secs());
        let wait = request.wait_seconds.unwrap_or(20).min(left);
        Ok(self.report(id, &running, wait).await)
    }

    #[tool(
        description = "Get new output from a command that run_command left running. Waits up to wait_seconds for it to finish.",
        annotations(title = "Read output", read_only_hint = true, open_world_hint = false)
    )]
    async fn read_output(&self, Parameters(request): Parameters<ReadOutput>) -> Reply {
        let running = self.shared.command(request.id)?;
        self.record("read_output", &running.text);
        Ok(self
            .report(request.id, &running, request.wait_seconds.unwrap_or(10))
            .await)
    }

    #[tool(
        description = "Type into a command that run_command started with interactive set to true, then get its new output.",
        annotations(
            title = "Send input",
            read_only_hint = false,
            destructive_hint = true,
            open_world_hint = true
        )
    )]
    async fn send_input(&self, Parameters(request): Parameters<SendInput>) -> Reply {
        let running = self.shared.command(request.id)?;
        let question = format!("Type into {}:\n\n{}", running.text, request.text);
        self.permit("send_input", Kind::Run, &request.text, &question)
            .await?;
        {
            let mut stdin = running.stdin.lock().await;
            let stdin = stdin
                .as_mut()
                .ok_or("Start the command with interactive set to true to type into it.")?;
            let sent = async {
                stdin.write_all(request.text.as_bytes()).await?;
                stdin.flush().await
            };
            timeout(Duration::from_secs(5), sent)
                .await
                .map_err(|_| "The command is not reading its input.")?
                .map_err(|error| format!("Could not type into the command: {error}"))?;
        }
        Ok(self.report(request.id, &running, 1).await)
    }

    #[tool(
        description = "Stop a running command and everything it started.",
        annotations(
            title = "Stop command",
            read_only_hint = false,
            destructive_hint = true,
            open_world_hint = false
        )
    )]
    async fn stop_command(&self, Parameters(request): Parameters<CommandId>) -> Reply {
        let running = self.shared.command(request.id)?;
        self.record("stop_command", &running.text);
        running.stop.cancel();
        Ok(self.report(request.id, &running, 5).await)
    }

    #[tool(
        description = "List the commands that are running, and finished ones with output nobody has read.",
        annotations(
            title = "List commands",
            read_only_hint = true,
            open_world_hint = false
        )
    )]
    async fn list_commands(&self) -> String {
        self.record("list_commands", "");
        let commands = self.shared.commands.lock().unwrap();
        if commands.is_empty() {
            return "No commands are running.".into();
        }
        let describe = |(id, command): (&u64, &Arc<Running>)| {
            let state = command.exit.borrow().clone();
            let state = state.unwrap_or_else(|| "Running".into());
            let seconds = command.started.elapsed().as_secs();
            format!("{id}  {state}, started {seconds} s ago  {}\n", command.text)
        };
        commands.iter().map(describe).collect()
    }

    #[tool(
        description = "Read a text file.",
        annotations(title = "Read file", read_only_hint = true, open_world_hint = false)
    )]
    async fn read_file(&self, Parameters(request): Parameters<ReadFile>) -> Reply {
        let path = resolve(&request.path);
        self.permit("read_file", Kind::Read, &request.path, &shown(&path))
            .await?;
        let file = fs::File::open(&path).map_err(failure(&path))?;
        let size = file.metadata().map_err(failure(&path))?.len();
        let mut bytes = Vec::new();
        // shortcut: only the first 10 MB, read in chunks when someone needs more of a log.
        file.take(READ_LIMIT)
            .read_to_end(&mut bytes)
            .map_err(failure(&path))?;
        if bytes.contains(&0) {
            return Err(format!("{} is not text ({size} bytes)", path.display()));
        }
        let text = String::from_utf8_lossy(&bytes);
        let first = request.first_line.unwrap_or(1).max(1);
        let total = text.lines().count();
        let mut part = String::new();
        let mut last = first - 1;
        for line in text
            .split_inclusive('\n')
            .skip(first - 1)
            .take(request.lines.unwrap_or(2000))
        {
            if !part.is_empty() && part.len() + line.len() > 2 * OUTPUT_LIMIT {
                break;
            }
            part.push_str(line);
            last += 1;
        }
        if size > READ_LIMIT {
            part.push_str(&format!(
                "\n[{size} bytes in all. Use run_command to look past the first {READ_LIMIT}.]"
            ));
        } else if last < total || first > 1 {
            part.push_str(&format!("\n[Lines {first} to {last} of {total}]"));
        }
        Ok(part)
    }

    #[tool(
        description = "Create a text file or replace all of its content. Missing folders are created. To change part of a file, use edit_file.",
        annotations(
            title = "Write file",
            read_only_hint = false,
            destructive_hint = true,
            open_world_hint = false
        )
    )]
    async fn write_file(&self, Parameters(request): Parameters<WriteFile>) -> Reply {
        let path = resolve(&request.path);
        let exists = if path.exists() { "Replace" } else { "Create" };
        let question = format!("{exists} {} with:\n\n{}", shown(&path), request.content);
        self.permit("write_file", Kind::Change, &request.path, &question)
            .await?;
        if let Some(folder) = path.parent() {
            fs::create_dir_all(folder).map_err(failure(folder))?;
        }
        keep_own_settings(&path)?;
        fs::write(&path, &request.content).map_err(failure(&path))?;
        Ok(format!(
            "Wrote {} bytes to {}",
            request.content.len(),
            path.display()
        ))
    }

    #[tool(
        description = "Replace exact text in a file.",
        annotations(
            title = "Edit file",
            read_only_hint = false,
            destructive_hint = true,
            open_world_hint = false
        )
    )]
    async fn edit_file(&self, Parameters(request): Parameters<EditFile>) -> Reply {
        let path = resolve(&request.path);
        let every = if request.replace_all {
            " everywhere"
        } else {
            ""
        };
        let question = format!(
            "In {}, replace{every}:\n\n{}\n\nwith:\n\n{}",
            shown(&path),
            request.old_text,
            request.new_text
        );
        self.permit("edit_file", Kind::Change, &request.path, &question)
            .await?;
        keep_own_settings(&path)?;
        let text = fs::read_to_string(&path).map_err(failure(&path))?;
        let (edited, count) = edit(
            &text,
            &request.old_text,
            &request.new_text,
            request.replace_all,
        )?;
        fs::write(&path, edited).map_err(failure(&path))?;
        Ok(format!("Replaced {count} in {}", path.display()))
    }

    #[tool(
        description = "List what is in a folder. Folders end with a slash, and files show their size in bytes.",
        annotations(title = "List folder", read_only_hint = true, open_world_hint = false)
    )]
    async fn list_folder(&self, Parameters(request): Parameters<ListFolder>) -> Reply {
        let path = resolve(&request.path);
        let question = format!("List the folder {}", shown(&path));
        self.permit("list_folder", Kind::Read, &request.path, &question)
            .await?;
        let mut entries: Vec<String> = fs::read_dir(&path)
            .map_err(failure(&path))?
            .filter_map(Result::ok)
            .map(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                match fs::metadata(entry.path()) {
                    Ok(data) if data.is_dir() => format!("{name}/"),
                    Ok(data) => format!("{name}  {}", data.len()),
                    Err(_) => name,
                }
            })
            .collect();
        entries.sort();
        let total = entries.len();
        entries.truncate(1000);
        if total > entries.len() {
            entries.push(format!("[1000 of {total}]"));
        }
        Ok(format!("{}\n{}", path.display(), entries.join("\n")))
    }

    async fn report(&self, id: u64, running: &Running, wait: u64) -> String {
        let wait = Duration::from_secs(wait.min(LONGEST_WAIT));
        let exit = running.finished(wait).await;
        let output = running.output.lock().unwrap().take(exit.is_some());
        let state = match exit {
            Some(exit) => {
                self.shared.commands.lock().unwrap().remove(&id);
                exit
            }
            None if self.from.is_some() => {
                format!("Still running, id {id}. Name this device again to use the id")
            }
            None => format!("Still running, id {id}"),
        };
        format!("{state}\n{output}")
    }
}

#[tool_handler(router = tools())]
impl ServerHandler for Computer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(
                "n4tsulink",
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions(format!(
                "These tools act on {}, a real computer that belongs to the user. Call computer_info first. {} They also reach the user's other devices: list_devices shows them with their own project folders, and every tool takes a device. The user may be asked to approve a call, on the device it is for, so it can take a while. If a call is refused, respect that and tell the user.",
                computer_name(),
                self.shared.folders.guidance()
            ))
    }

    /// Ends a call that the app gave up on, so that the user is not asked about it any more.
    async fn call_tool(
        &self,
        mut request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let _call = Call::new(&self.shared);
        let given_up = context.ct.clone();
        let call = async {
            let arguments = request.arguments.get_or_insert_default();
            let device = arguments.remove("device").unwrap_or_default();
            // A device that passed calls on could do so in circles.
            if self.from.is_some() && (!device.is_null() || request.name == "list_devices") {
                let reason = "A device does not pass calls on to other devices.";
                return Err(ErrorData::invalid_params(reason, None));
            }
            match &device {
                Value::Null => {}
                Value::String(name) => {
                    if request.name != "list_devices"
                        && let Some(result) = self.elsewhere(name, &request.name, arguments).await?
                    {
                        return Ok(result.into());
                    }
                }
                _ => return Err(ErrorData::invalid_params("device must be a name", None)),
            }
            let place = match &*request.name {
                "run_command" => arguments.get("folder"),
                "read_file" | "write_file" | "edit_file" | "list_folder" => arguments.get("path"),
                _ => {
                    return tools()
                        .call(ToolCallContext::new(self, request, context))
                        .await;
                }
            };
            let place = place.and_then(Value::as_str).map(str::to_owned);
            let mut response = tools()
                .call(ToolCallContext::new(self, request, context))
                .await?;
            if let CallToolResponse::Complete(result) = &mut response
                && result.is_error != Some(true)
                && let Some(note) = self.shared.folders.reminder(place.as_deref())
            {
                // Apart from the answer, so that nobody takes it for a part of a file.
                result.content.push(ContentBlock::text(note));
            }
            Ok(response)
        };
        tokio::select! {
            result = call => result,
            () = given_up.cancelled() => Err(ErrorData::internal_error("Cancelled", None)),
        }
    }
}

pub fn system_name() -> String {
    fs::read_to_string("/etc/os-release")
        .ok()
        .and_then(|text| {
            let name = text.lines().find_map(|l| l.strip_prefix("PRETTY_NAME="))?;
            Some(name.trim_matches('"').to_owned())
        })
        .unwrap_or_else(|| match std::env::consts::OS {
            "windows" => "Windows".into(),
            "macos" => "macOS".into(),
            other => other.into(),
        })
}

pub fn computer_name() -> String {
    hostname::get()
        .ok()
        .and_then(|name| name.into_string().ok())
        .unwrap_or_else(|| "This computer".into())
}

fn edit(text: &str, old: &str, new: &str, all: bool) -> Result<(String, usize), String> {
    if old.is_empty() {
        return Err("old_text is empty".into());
    }
    let (mut old, mut new) = (old.to_owned(), new.to_owned());
    // Apps write "\n" even when a Windows file uses "\r\n".
    if !text.contains(&old) && text.contains("\r\n") && !old.contains('\r') {
        old = old.replace('\n', "\r\n");
        new = new.replace("\r\n", "\n").replace('\n', "\r\n");
    }
    match text.matches(&old).count() {
        0 => Err("old_text is not in the file. Read the file again and copy it exactly.".into()),
        count if count > 1 && !all => Err(format!(
            "old_text occurs {count} times. Add surrounding text to make it unique, or set replace_all."
        )),
        count => Ok((text.replace(&old, &new), count)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(command: &str, wait: u64, interactive: bool) -> Parameters<RunCommand> {
        Parameters(RunCommand {
            command: command.into(),
            folder: None,
            wait_seconds: Some(wait),
            interactive,
        })
    }

    fn id(started: &str) -> u64 {
        let id = started.strip_prefix("Still running, id ").expect(started);
        id.lines().next().unwrap().parse().unwrap()
    }

    /// Reads on until the command has printed `text`.
    /// PowerShell and login shells can take many seconds to start on a busy computer.
    async fn read_until(computer: &Computer, id: u64, mut output: String, text: &str) {
        for _ in 0..40 {
            if output.contains(text) {
                return;
            }
            let more = ReadOutput {
                id,
                wait_seconds: Some(1),
            };
            output = computer.read_output(Parameters(more)).await.unwrap();
        }
        panic!("{text:?} is missing: {output}");
    }

    #[tokio::test]
    async fn commands_report_output_and_exit_code() {
        let computer = Computer::new(Arc::new(Shared::allowing_all()));
        let quoted = computer
            .run_command(run(r#"echo "héllo 'there'""#, 20, false))
            .await;
        assert_eq!(quoted.unwrap().trim_end(), "Exit code 0\nhéllo 'there'");
        let odd = r#"a "b" \" \\ %PATH% | & > ^ 日本 \"#;
        let print = if cfg!(windows) { "echo" } else { "printf %s" };
        let printed = run(&format!("{print} '{odd}'"), 20, false);
        let printed = computer.run_command(printed).await.unwrap();
        assert_eq!(printed.trim_end(), format!("Exit code 0\n{odd}"));
        let wrong = if cfg!(windows) {
            "Write-Error 'as plain text'"
        } else {
            "echo 'as plain text' >&2; false"
        };
        let wrong = computer.run_command(run(wrong, 20, false)).await.unwrap();
        assert!(wrong.starts_with("Exit code 1\n"), "{wrong}");
        assert!(wrong.contains("as plain text"), "{wrong}");
        assert!(!wrong.contains("CLIXML"), "{wrong}");
        let failed = computer.run_command(run("exit 7", 20, false)).await;
        assert_eq!(failed.unwrap().trim_end(), "Exit code 7");
        assert!(computer.shared.commands.lock().unwrap().is_empty());
    }

    #[test]
    fn own_settings_are_found_through_detours() {
        let root = std::env::temp_dir().join(format!("n4tsulink-own-{}", std::process::id()));
        let own = root.join("own");
        fs::create_dir_all(&own).unwrap();
        fs::create_dir_all(root.join("other")).unwrap();
        assert!(is_inside(&own.join("permissions.json"), &own));
        assert!(is_inside(&root.join("other/../own/new/file"), &own));
        assert!(!is_inside(&root.join("other/file"), &own));
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&own, root.join("link")).unwrap();
            let file = root.join("link/permissions.json");
            assert!(is_inside(&file, &own));
            let real = own.canonicalize().unwrap().join("permissions.json");
            assert!(shown(&file).contains(&format!("(really {})", real.display())));
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn refused_calls_do_nothing() {
        let mut rules = Rules::default();
        for kind in Kind::ALL {
            rules.set(kind, crate::permissions::Rule::Block);
        }
        let computer = Computer::new(Arc::new(Shared::new(
            rules,
            Folders::default(),
            true,
            false,
        )));
        let path = std::env::temp_dir().join(format!("n4tsulink-no-{}", std::process::id()));
        let shown = path.to_string_lossy().into_owned();
        let command = format!("echo x > '{shown}'");
        assert!(computer.run_command(run(&command, 5, false)).await.is_err());
        let file = WriteFile {
            path: shown.clone(),
            content: "x".into(),
        };
        assert!(computer.write_file(Parameters(file)).await.is_err());
        assert!(!path.exists());
        fs::write(&path, "kept").unwrap();
        let edit = EditFile {
            path: shown.clone(),
            old_text: "kept".into(),
            new_text: "lost".into(),
            replace_all: false,
        };
        assert!(computer.edit_file(Parameters(edit)).await.is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "kept");
        let read = ReadFile {
            path: shown.clone(),
            first_line: None,
            lines: None,
        };
        assert!(computer.read_file(Parameters(read)).await.is_err());
        let folder = ListFolder { path: "~".into() };
        assert!(computer.list_folder(Parameters(folder)).await.is_err());
        fs::remove_file(path).unwrap();
        let activity = computer.shared.activity.lock().unwrap();
        assert_eq!(activity.len(), 5);
        assert!(activity.iter().all(|entry| entry.refused));
    }

    #[tokio::test]
    async fn long_commands_can_be_read_and_stopped() {
        let computer = Computer::new(Arc::new(Shared::allowing_all()));
        let command = if cfg!(windows) {
            "echo ready; Start-Sleep 60"
        } else {
            "echo ready; sleep 60 | cat"
        };
        let started = computer.run_command(run(command, 1, false)).await.unwrap();
        let id = id(&started);
        read_until(&computer, id, started, "ready").await;
        // Another connection shares the same commands.
        let other = Computer::new(Arc::clone(&computer.shared));
        assert!(other.list_commands().await.contains("Running"));
        let stopping = Instant::now();
        let stopped = other.stop_command(Parameters(CommandId { id })).await;
        assert!(!stopped.unwrap().starts_with("Still running"));
        assert!(stopping.elapsed() < Duration::from_secs(5));
        assert!(other.shared.command(id).is_err());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn interactive_commands_take_input() {
        let computer = Computer::new(Arc::new(Shared::allowing_all()));
        let started = computer.run_command(run("cat", 0, true)).await;
        let id = id(&started.unwrap());
        let input = SendInput {
            id,
            text: "hi\n".into(),
        };
        let reply = computer.send_input(Parameters(input)).await.unwrap();
        read_until(&computer, id, reply, "hi\n").await;
        computer.shared.end_own().await;
    }

    #[test]
    fn output_keeps_the_end_and_whole_characters() {
        let mut output = Output::default();
        output.push(&vec![b'a'; OUTPUT_LIMIT]);
        output.push(b"end\xc3");
        let first = output.take(false);
        assert!(first.starts_with("[4 earlier bytes left out]"));
        assert!(first.ends_with("end"));
        output.push(b"\xa9");
        assert_eq!(output.take(false), "é");
    }

    #[test]
    fn edits_need_one_exact_match() {
        assert_eq!(edit("a b", "b", "c", false).unwrap().0, "a c");
        assert!(edit("b b", "b", "c", false).is_err());
        assert_eq!(edit("b b", "b", "c", true).unwrap(), ("c c".into(), 2));
        assert!(edit("a", "z", "c", false).is_err());
        assert!(edit("a", "", "c", true).is_err());
        let windows = edit("one\r\ntwo\r\n", "one\ntwo", "1\n2", false).unwrap();
        assert_eq!(windows.0, "1\r\n2\r\n");
    }

    #[tokio::test]
    async fn files_round_trip() {
        let computer = Computer::new(Arc::new(Shared::allowing_all()));
        let folder = std::env::temp_dir().join(format!("n4tsulink-{}", std::process::id()));
        let path = folder.join("new/notes.txt").to_string_lossy().into_owned();
        let content: String = (1..=5).map(|line| format!("line {line}\n")).collect();
        let file = WriteFile {
            path: path.clone(),
            content: content.clone(),
        };
        computer.write_file(Parameters(file)).await.unwrap();
        let read = |first_line, lines| {
            let path = path.clone();
            computer.read_file(Parameters(ReadFile {
                path,
                first_line,
                lines,
            }))
        };
        assert_eq!(read(None, None).await.unwrap(), content);
        assert_eq!(
            read(Some(2), Some(2)).await.unwrap(),
            "line 2\nline 3\n\n[Lines 2 to 3 of 5]"
        );
        let folder_path = folder.to_string_lossy().into_owned();
        let listed = computer
            .list_folder(Parameters(ListFolder { path: folder_path }))
            .await;
        assert!(listed.unwrap().ends_with("new/"));
        fs::remove_dir_all(folder).unwrap();
    }
}
