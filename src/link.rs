//! The permanent public link: its secret, the Tailscale checks, and the server behind it.

use std::{
    fs,
    io::Write as _,
    net::Ipv4Addr,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, bail, ensure};
use axum::{
    Router,
    body::Body,
    extract::{Request, State as Extracted},
    http::{StatusCode, header},
    response::{IntoResponse as _, Response},
};
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};
use serde_json::Value;
use subtle::ConstantTimeEq as _;
use tokio::{
    io::{AsyncBufReadExt as _, AsyncRead, BufReader},
    net::TcpListener,
    process::Command,
    sync::mpsc,
    time::{sleep, timeout},
};
use tokio_util::sync::CancellationToken;

use crate::{
    names,
    tools::{Computer, Shared, contained},
};

/// Where this computer can be reached, and the secret that lets apps in.
#[derive(Clone, Default)]
pub struct Address {
    pub host: String,
    pub secret: String,
}

impl Address {
    /// For apps that only take a URL.
    pub fn url(&self) -> String {
        format!("https://{}/{}/mcp", self.host, self.secret)
    }

    /// For apps that can send the secret in a header.
    pub fn endpoint(&self) -> String {
        format!("https://{}/mcp", self.host)
    }
}

pub fn settings_file(name: &str) -> Result<PathBuf> {
    let project = directories::ProjectDirs::from("", "", "n4tsulink")
        .context("Could not find your settings folder")?;
    Ok(project.config_dir().join(name))
}

pub fn load_secret() -> Result<String> {
    let file = settings_file("secret")?;
    match fs::read_to_string(&file) {
        Ok(text) => {
            let secret = text.trim();
            ensure!(
                secret.len() == 64 && secret.bytes().all(|byte| byte.is_ascii_hexdigit()),
                "{} is damaged. Delete it to get a new link.",
                file.display()
            );
            Ok(secret.to_owned())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => new_secret(),
        Err(error) => Err(error).with_context(|| format!("Could not read {}", file.display())),
    }
}

pub fn random_hex<const BYTES: usize>() -> Result<String> {
    let mut bytes = [0; BYTES];
    getrandom::fill(&mut bytes).map_err(|error| anyhow::anyhow!("No random numbers: {error}"))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Replaces the secret, so that the old link stops working.
pub fn new_secret() -> Result<String> {
    let secret = random_hex::<32>()?;
    let file = settings_file("secret")?;
    save_private(&file, &secret).with_context(|| format!("Could not save {}", file.display()))?;
    Ok(secret)
}

pub fn save_private(file: &Path, content: &str) -> std::io::Result<()> {
    if let Some(folder) = file.parent() {
        fs::create_dir_all(folder)?;
    }
    let partial = file.with_extension("new");
    // It may be left over from an interrupted save, with other permissions.
    let _ = fs::remove_file(&partial);
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(&partial)?.write_all(content.as_bytes())?;
    fs::rename(partial, file)
}

pub fn load_switch(name: &str) -> bool {
    settings_file(name).is_ok_and(|file| read_switch(&file))
}

/// Only a missing setting counts as on, so that a damaged one opens nothing.
fn read_switch(file: &Path) -> bool {
    match fs::read_to_string(file) {
        Ok(text) => text.trim() == "on",
        Err(error) => error.kind() == std::io::ErrorKind::NotFound,
    }
}

pub fn save_switch(name: &str, on: bool) -> Result<()> {
    let file = settings_file(name)?;
    save_private(&file, if on { "on" } else { "off" })
        .with_context(|| format!("Could not save {}", file.display()))
}

/// What still has to be done before the link can work.
#[derive(Clone, Default, PartialEq)]
pub struct Setup {
    pub checked: bool,
    pub installed: bool,
    pub signed_in: bool,
    /// Linux lets only root change Tailscale until a user is made its operator.
    pub allowed: bool,
    pub funnel: bool,
    pub host: String,
}

impl Setup {
    /// Turning Funnel on is part of going online, so it is not needed here.
    pub fn can_start(&self) -> bool {
        self.installed && self.signed_in && self.allowed && !self.host.is_empty()
    }
}

fn tailscale(arguments: &[&str]) -> Command {
    // Windows gives a new PATH only to apps that start after Tailscale was installed.
    let usual = Path::new(r"C:\Program Files\Tailscale\tailscale.exe");
    let mut command = Command::new(if cfg!(windows) && usual.exists() {
        usual
    } else {
        Path::new("tailscale")
    });
    command
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

pub async fn tailscale_json(arguments: &[&str]) -> std::io::Result<Value> {
    let output = tailscale_says(arguments).await?;
    Ok(serde_json::from_slice(&output).unwrap_or_default())
}

async fn tailscale_says(arguments: &[&str]) -> std::io::Result<Vec<u8>> {
    let child = contained(tailscale(arguments)).spawn()?;
    let output = timeout(
        Duration::from_secs(10),
        Box::into_pin(child.wait_with_output()),
    )
    .await
    .map_err(|_| std::io::Error::from(std::io::ErrorKind::TimedOut))??;
    Ok(output.stdout)
}

/// Makes Tailscale keep this computer's public name while no tunnel is open. Otherwise the name
/// goes away with the tunnel, and after the next start, others say for minutes that it is unknown.
async fn keep_name(host: &str) {
    let Ok(config) = tailscale_says(&["serve", "status", "--json"]).await else {
        return;
    };
    if let Some(config) = with_name(&config, host) {
        let set = ["debug", "localapi", "POST", "serve-config", &config];
        let _ = tailscale_says(&set).await;
    }
}

/// Tailscale's settings with a Funnel that is off. It keeps the name, but nothing answers there.
/// Returns none if they are fine, or if a tunnel is open, whose end must not be undone.
fn with_name(config: &[u8], host: &str) -> Option<String> {
    let mut config: Option<serde_json::Map<String, Value>> = serde_json::from_slice(config).ok()?;
    let config = config.get_or_insert_default();
    let used = |name| config.get(name).is_some_and(|value| !value.is_null());
    if used("AllowFunnel") || used("Foreground") {
        return None;
    }
    let funnel = serde_json::json!({ format!("{host}:443"): false });
    config.insert("AllowFunnel".into(), funnel);
    serde_json::to_string(config).ok()
}

pub async fn check_setup() -> Setup {
    let (status, prefs) = tokio::join!(
        tailscale_json(&["status", "--json"]),
        tailscale_json(&["debug", "prefs"])
    );
    let status = match status {
        Ok(status) => status,
        Err(error) => {
            return Setup {
                checked: true,
                installed: error.kind() != std::io::ErrorKind::NotFound,
                ..Setup::default()
            };
        }
    };
    let user = std::env::var("USER").unwrap_or_default();
    read_setup(&status, &prefs.unwrap_or_default(), &user)
}

fn read_setup(status: &Value, prefs: &Value, user: &str) -> Setup {
    let this = &status["Self"];
    // Without readable preferences, starting the tunnel reports what is wrong.
    let operator = prefs.is_null() || prefs["OperatorUser"] == user;
    Setup {
        checked: true,
        installed: true,
        signed_in: status["BackendState"] == "Running",
        allowed: !cfg!(target_os = "linux") || user == "root" || operator,
        funnel: ["funnel", "https"]
            .iter()
            .all(|capability| this["CapMap"].get(capability).is_some()),
        host: this["DNSName"]
            .as_str()
            .unwrap_or_default()
            .trim_end_matches('.')
            .to_owned(),
    }
}

#[derive(Clone)]
pub enum State {
    Offline,
    Starting(&'static str),
    /// Tailscale wants the user to allow Funnel on this page first.
    NeedsApproval(String),
    Online(Instant),
    Failed(String),
}

pub type Status = Arc<Mutex<State>>;

pub type Server = StreamableHttpService<Computer, LocalSessionManager>;

/// Speaks MCP with whoever has passed the checks in front of it.
pub fn server(computer: Computer) -> Server {
    let config = StreamableHttpServerConfig::default()
        // Commands are shared by all connections, so sessions would add nothing.
        .with_legacy_session_mode(false)
        .with_json_response(true)
        // This guards servers without checks of their own.
        .disable_allowed_hosts();
    Server::new(move || Ok(computer.clone()), Arc::default(), config)
}

/// Serves apps that know the secret, which they send in the path or as a bearer token.
pub fn router(secret: &str, shared: Arc<Shared>) -> Router {
    Router::new()
        .fallback(gate)
        .with_state((Arc::from(secret), server(Computer::new(shared))))
}

async fn gate(
    Extracted((secret, server)): Extracted<(Arc<str>, Server)>,
    request: Request,
) -> Response {
    let mut response = answer(&secret, &server, request).await;
    // A refused request may not have been read to its end. Tailscale would still reuse the
    // connection, and the next app's request would fail on it.
    if !response.status().is_success() {
        let close = header::HeaderValue::from_static("close");
        response.headers_mut().insert(header::CONNECTION, close);
    }
    response
}

async fn answer(secret: &str, server: &Server, request: Request) -> Response {
    let path = request.uri().path();
    let (given, refusal) = if path == "/mcp" {
        let given = request
            .headers()
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split_once(' '))
            .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
            .map(|(_, token)| token.trim());
        let challenge = [(header::WWW_AUTHENTICATE, "Bearer")];
        (given, (StatusCode::UNAUTHORIZED, challenge).into_response())
    } else {
        let given = path
            .strip_prefix('/')
            .and_then(|path| path.strip_suffix("/mcp"));
        (given, StatusCode::NOT_FOUND.into_response())
    };
    if !given.is_some_and(|given| given.as_bytes().ct_eq(secret.as_bytes()).into()) {
        return refusal;
    }
    server.handle(request).await.map(Body::new)
}

/// Keeps this computer online until `stop` is cancelled.
pub async fn run(address: Address, shared: Arc<Shared>, stop: CancellationToken, status: Status) {
    let set = |state| *status.lock().unwrap() = state;
    set(State::Starting("Opening the tunnel"));
    let result = tokio::select! {
        result = serve(&address, &shared, &set) => result,
        () = stop.cancelled() => Ok(()),
    };
    shared.end_own().await;
    set(match result {
        Ok(()) => State::Offline,
        Err(error) => State::Failed(format!("{error:#}")),
    });
}

async fn serve(address: &Address, shared: &Arc<Shared>, set: &impl Fn(State)) -> Result<()> {
    keep_name(&address.host).await;
    // Any free port will do, because only the tunnel uses it.
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let port = listener.local_addr()?.port().to_string();
    let server = axum::serve(listener, router(&address.secret, Arc::clone(shared)));

    let mut command = contained(tailscale(&["funnel", &port]));
    // The tunnel must not outlive this app, or another program could get its port.
    #[cfg(target_os = "linux")]
    command.wrap(process_wrap::tokio::PropagateThreadDeath::default());
    let mut tunnel = command.spawn().context("Could not start Tailscale")?;
    let (sender, mut lines) = mpsc::unbounded_channel();
    let stdout = tunnel.stdout().take().expect("stdout is piped");
    let stderr = tunnel.stderr().take().expect("stderr is piped");
    tokio::spawn(forward_lines(stdout, sender.clone()));
    tokio::spawn(forward_lines(stderr, sender));

    let watch_tunnel = async {
        let mut said = Vec::new();
        while let Some(line) = lines.recv().await {
            if let Some(page) = approval_page(&line) {
                set(State::NeedsApproval(page));
            } else if line.contains("Available on the internet") {
                set(State::Starting("Waiting for the internet to find it"));
                wait_until_reachable(&address.host).await?;
                set(State::Online(Instant::now()));
            }
            said.push(line);
        }
        let _ = tunnel.wait().await;
        if said
            .iter()
            .any(|line| line.contains("listener already exists"))
        {
            bail!(
                "Another tunnel is already open on this computer. Close the other N4TSULINK, or run \"tailscale funnel status\" to see what uses it."
            );
        }
        bail!("Tailscale closed the tunnel. {}", said.join("\n"))
    };
    tokio::select! {
        result = watch_tunnel => result,
        result = server => result.context("The server stopped"),
    }
}

async fn forward_lines(from: impl AsyncRead + Unpin, to: mpsc::UnboundedSender<String>) {
    let mut lines = BufReader::new(from).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        if !line.trim().is_empty() && to.send(line).is_err() {
            break;
        }
    }
}

fn approval_page(line: &str) -> Option<String> {
    line.split_whitespace()
        .find(|word| word.starts_with("https://login.tailscale.com/"))
        .map(str::to_owned)
}

/// Waits until the link works from outside. A new name takes a few minutes to spread.
async fn wait_until_reachable(host: &str) -> Result<()> {
    let started = Instant::now();
    let mut servers = names::servers(host).await;
    let mut lookups_failed = 0;
    loop {
        match names::address(host, &mut servers).await {
            // Some networks block this lookup, which says nothing about the link itself.
            Err(_) if lookups_failed == 4 => return Ok(()),
            Err(_) => lookups_failed += 1,
            Ok(Some(address)) if answers(host, address).await => return Ok(()),
            Ok(_) => {}
        }
        ensure!(
            started.elapsed() < Duration::from_secs(900),
            "https://{host} cannot be reached from the internet yet. Try again in a few minutes."
        );
        sleep(Duration::from_secs(1)).await;
    }
}

pub fn client() -> reqwest::ClientBuilder {
    reqwest::Client::builder().timeout(Duration::from_secs(15))
}

async fn answers(host: &str, address: Ipv4Addr) -> bool {
    let Ok(client) = client().resolve(host, (address, 443).into()).build() else {
        return false;
    };
    let reply = client.get(format!("https://{host}/mcp")).send().await;
    reply.is_ok_and(|reply| reply.status() == StatusCode::UNAUTHORIZED)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const SECRET: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    async fn start() -> String {
        start_with(Arc::new(Shared::allowing_all())).await
    }

    async fn start_with(shared: Arc<Shared>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let router = router(SECRET, shared);
        tokio::spawn(async move { axum::serve(listener, router).await });
        base
    }

    fn call(url: String, body: &Value) -> reqwest::RequestBuilder {
        reqwest::Client::new()
            .post(url)
            .header("accept", "application/json, text/event-stream")
            // Requests arrive through the tunnel with the public name.
            .header("host", "computer.example.ts.net")
            .json(body)
    }

    #[tokio::test]
    async fn only_the_secret_opens_the_link() {
        let base = start().await;
        let list = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"});
        let wrong = SECRET.replace('0', "1");
        for (path, bearer, expected) in [
            (format!("/{SECRET}/mcp"), None, 200),
            ("/mcp".into(), Some(SECRET), 200),
            ("/mcp".into(), None, 401),
            ("/mcp".into(), Some(wrong.as_str()), 401),
            ("/mcp".into(), Some(""), 401),
            (format!("/{wrong}/mcp"), Some(SECRET), 404),
            (format!("/{}/mcp", &SECRET[..63]), None, 404),
            ("//mcp".into(), None, 404),
            (format!("/{SECRET}"), None, 404),
            ("/".into(), None, 404),
        ] {
            let mut request = call(format!("{base}{path}"), &list);
            if let Some(bearer) = bearer {
                request = request.bearer_auth(bearer);
            }
            let reply = request.send().await.unwrap();
            assert_eq!(reply.status(), expected, "{path} {bearer:?}");
            let closes = reply.headers().contains_key("connection");
            assert_eq!(closes, expected != 200, "{path} {bearer:?}");
        }
    }

    #[tokio::test]
    async fn apps_can_connect_and_use_tools() {
        let base = start().await;
        let ask = async |body: Value| -> Value {
            let reply = call(format!("{base}/{SECRET}/mcp"), &body).send().await;
            reply.unwrap().json().await.unwrap()
        };
        let hello = ask(
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "test", "version": "1"}}}),
        )
        .await;
        assert_eq!(hello["result"]["serverInfo"]["name"], "n4tsulink");
        let tools = ask(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"})).await;
        assert_eq!(tools["result"]["tools"].as_array().unwrap().len(), 11);
        let info = ask(
            json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {
            "name": "computer_info", "arguments": {}}}),
        )
        .await;
        let text = info["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("Home folder: "), "{text}");
        let missing = ask(
            json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {
            "name": "read_file", "arguments": {"path": "/no/such/file"}}}),
        )
        .await;
        assert_eq!(missing["result"]["isError"], true);
    }

    #[tokio::test]
    async fn a_question_ends_when_the_app_gives_up() {
        let shared = Arc::<Shared>::default();
        shared.permissions.ask_with(|| {});
        let base = start_with(Arc::clone(&shared)).await;
        let app = tokio::spawn(
            call(
                format!("{base}/{SECRET}/mcp"),
                &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {
                "name": "run_command", "arguments": {"command": "echo no"}}}),
            )
            .send(),
        );
        let asking = async |expected: bool| {
            timeout(Duration::from_secs(5), async {
                while shared.permissions.next().is_some() != expected {
                    sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("the question appears and goes away in time");
        };
        asking(true).await;
        app.abort();
        asking(false).await;
    }

    #[test]
    fn setup_is_read_from_tailscale() {
        let status = json!({"BackendState": "Running", "Self": {
            "DNSName": "pc.example.ts.net.", "CapMap": {"funnel": null, "https": null}}});
        let ready = read_setup(&status, &json!({"OperatorUser": "me"}), "me");
        assert!(ready.can_start() && ready.funnel);
        assert_eq!(ready.host, "pc.example.ts.net");
        let other = read_setup(&status, &json!({"OperatorUser": ""}), "me");
        assert_eq!(other.can_start(), !cfg!(target_os = "linux"));
        let signed_out = json!({"BackendState": "NeedsLogin", "Self": {"DNSName": ""}});
        let signed_out = read_setup(&signed_out, &Value::Null, "me");
        assert!(!signed_out.signed_in && !signed_out.funnel && !signed_out.can_start());
    }

    #[test]
    fn a_damaged_switch_counts_as_off() {
        let folder = std::env::temp_dir().join(format!("n4tsulink-switch-{}", std::process::id()));
        let file = folder.join("bridge");
        assert!(read_switch(&file));
        for (content, on) in [("on", true), ("off", false), ("", false), ("yes", false)] {
            save_private(&file, content).unwrap();
            assert_eq!(read_switch(&file), on, "{content}");
        }
        assert!(!read_switch(&folder));
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn tailscale_keeps_the_name() {
        let named = |config: &str| with_name(config.as_bytes(), "pc.example.ts.net");
        for empty in ["null", "{}", r#"{"Foreground": null}"#] {
            let config: Value = serde_json::from_str(&named(empty).unwrap()).unwrap();
            let funnel = &config["AllowFunnel"]["pc.example.ts.net:443"];
            assert_eq!(funnel, &json!(false), "{empty}");
        }
        let other = named(r#"{"TCP": {"22": {"TCPForward": "a:1"}}}"#).unwrap();
        assert!(other.contains("TCPForward"), "the rest stays as it is");
        for fine in [
            "",
            "an error",
            r#"{"AllowFunnel": {"pc.example.ts.net:443": false}}"#,
            r#"{"Foreground": {"1": {}}}"#,
        ] {
            assert_eq!(named(fine), None, "{fine}");
        }
    }

    #[test]
    fn approval_pages_are_found() {
        let line = "         https://login.tailscale.com/f/funnel?node=abc";
        assert_eq!(approval_page(line).unwrap(), line.trim());
        assert!(approval_page("https://pc.example.ts.net/").is_none());
    }

    #[test]
    fn secrets_are_saved_privately() {
        let folder = std::env::temp_dir().join(format!("n4tsulink-secret-{}", std::process::id()));
        let file = folder.join("secret");
        save_private(&file, "first").unwrap();
        save_private(&file, "second").unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "second");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                fs::metadata(&file).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        fs::remove_dir_all(folder).unwrap();
    }
}
