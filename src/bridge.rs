//! The bridge between the user's own devices, inside their private Tailscale network.
//!
//! Each device keeps a door open on its Tailscale address. Whoever knocks has to pass two checks:
//! Tailscale must list the sender under the same account, and N4TSULINK on the sender must confirm
//! that it sent this very request. The second one keeps out web pages, containers and hotspot
//! guests, whose traffic also leaves from the address of a device.

use std::{
    collections::{BTreeMap, BTreeSet},
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::Result;
use axum::{
    Router,
    body::Body,
    extract::{ConnectInfo, Request, State},
    http::{HeaderMap, Method, StatusCode, header},
    response::{IntoResponse as _, Response},
};
use rmcp::{
    ErrorData,
    model::{CallToolResult, JsonObject},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::{Notify, Semaphore},
    task::{JoinHandle, JoinSet},
    time::{sleep, timeout},
};
use tokio_util::sync::CancellationToken;

use crate::{
    folders::{Folders, Found, describe},
    link,
    tools::{Computer, Shared, computer_name, system_name},
};

/// Below the range that systems hand out to outgoing connections.
const PORT: u16 = 17426;
/// Every request carries the sender's desk and a ticket. Web pages cannot send it without asking.
/// Devices are on different versions for a while after an update, so its format has to stay.
const TICKET: &str = "n4tsulink-ticket";
/// Leaves an app time to hear about it before it gives up on its call.
const LONGEST_CALL: Duration = Duration::from_secs(57);
/// The name of the switch among the settings.
pub const SETTING: &str = "bridge";
const LARGEST_REPLY: usize = 16_000_000;

/// One of the user's own computers, as Tailscale lists it.
#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    pub name: String,
    pub online: bool,
    addresses: Vec<IpAddr>,
}

impl Device {
    /// Both sides use the first address, so they meet on the same kind.
    fn address(&self) -> IpAddr {
        self.addresses[0]
    }

    fn door(&self) -> SocketAddr {
        (self.address(), PORT).into()
    }

    pub fn is_called(&self, name: &str) -> bool {
        self.name.eq_ignore_ascii_case(name.trim())
    }
}

#[derive(Clone, Debug)]
pub struct Tailnet {
    pub this: Device,
    pub others: Vec<Device>,
}

/// Finds the computers that belong to the same account as this one, and nobody else's.
fn read_tailnet(status: &Value) -> Result<Tailnet, String> {
    let tagged = |node: &Value| node["Tags"].as_array().is_some_and(|tags| !tags.is_empty());
    let device = |node: &Value| {
        let addresses: Vec<IpAddr> = node["TailscaleIPs"]
            .as_array()?
            .iter()
            .filter_map(|address| address.as_str()?.parse().ok())
            .collect();
        // The first part of the address is unique, unlike the name that a device gives itself.
        let name = node["DNSName"].as_str()?.split('.').next()?;
        (!name.is_empty() && !addresses.is_empty()).then(|| Device {
            name: name.to_owned(),
            online: node["Online"] == true,
            addresses,
        })
    };
    let this = &status["Self"];
    let owner = this["UserID"].as_u64().filter(|owner| *owner != 0);
    let (true, Some(owner), Some(own)) = (status["BackendState"] == "Running", owner, device(this))
    else {
        return Err("Tailscale is not connected on this computer.".into());
    };
    if tagged(this) {
        return Err("This computer has a tag in Tailscale, so it belongs to no account.".into());
    }
    let mine = |node: &&Value| {
        node["UserID"].as_u64() == Some(owner)
            && !tagged(node)
            // Someone else's sharing brought these here, whoever they belong to.
            && node["ShareeNode"] != true
            && node["AltSharerUserID"].as_u64().unwrap_or_default() == 0
            // N4TSULINK does not run on phones.
            && ["linux", "windows", "macOS"].iter().any(|system| node["OS"] == *system)
    };
    let mut others: Vec<Device> = status["Peer"]
        .as_object()
        .into_iter()
        .flat_map(|peers| peers.values())
        .filter(mine)
        .filter_map(device)
        .collect();
    others.sort_by(|one, other| one.name.cmp(&other.name));
    Ok(Tailnet { this: own, others })
}

/// A device that has passed the checks. Its desk tells two copies of N4TSULINK on it apart.
#[derive(Clone, Debug, PartialEq)]
pub struct Visitor {
    pub device: String,
    desk: u16,
}

/// What another device says about itself. Older versions may leave something out.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct Hello {
    pub version: String,
    pub system: String,
    pub folders: Vec<Found>,
}

/// How far another device can be used.
#[derive(Clone, Debug, PartialEq)]
pub enum Reach {
    Ready(Hello),
    Closed,
    Offline,
    Refused(String),
}

#[derive(Clone, Default)]
pub enum Door {
    #[default]
    Closed,
    Open,
    Stuck(String),
}

/// This computer's name in Tailscale and the other devices, or why there are none.
pub type Devices = Result<(String, Vec<(Device, Reach)>), String>;

/// Where other devices ask whether a request really came from here.
struct Desk {
    address: SocketAddr,
    task: JoinHandle<()>,
}

impl Drop for Desk {
    fn drop(&mut self) {
        self.task.abort();
    }
}

type Tickets = Arc<Mutex<BTreeSet<String>>>;

/// Lets one request pass, for as long as it is under way.
struct Ticket {
    text: String,
    header: String,
    valid: Tickets,
}

impl Drop for Ticket {
    fn drop(&mut self) {
        self.valid.lock().unwrap().remove(&self.text);
    }
}

pub struct Bridge {
    on: Mutex<bool>,
    switched: Notify,
    door: Mutex<Door>,
    desk: tokio::sync::Mutex<Option<Desk>>,
    tickets: Tickets,
    /// Devices where apps of this computer may have left commands running.
    visited: Mutex<BTreeMap<String, Device>>,
    /// Ends the calls that are under way when this computer goes offline.
    leaving: Mutex<CancellationToken>,
    /// Strangers could otherwise make this computer start any number of programs.
    checks: Semaphore,
    /// Stands in for Tailscale's own answer.
    #[cfg(test)]
    pub status: Mutex<Value>,
}

impl Default for Bridge {
    fn default() -> Self {
        Self::new(true)
    }
}

impl Bridge {
    pub fn new(on: bool) -> Self {
        Self {
            on: Mutex::new(on),
            switched: Notify::new(),
            door: Mutex::default(),
            desk: tokio::sync::Mutex::default(),
            tickets: Tickets::default(),
            visited: Mutex::default(),
            leaving: Mutex::default(),
            checks: Semaphore::new(4),
            #[cfg(test)]
            status: Mutex::default(),
        }
    }

    pub fn is_on(&self) -> bool {
        *self.on.lock().unwrap()
    }

    pub fn switch(&self, on: bool) -> Result<()> {
        *self.on.lock().unwrap() = on;
        self.switched.notify_one();
        link::save_switch(SETTING, on)
    }

    pub fn door(&self) -> Door {
        self.door.lock().unwrap().clone()
    }

    pub async fn tailnet(&self) -> Result<Tailnet, String> {
        let _turn = self.checks.acquire().await;
        #[cfg(test)]
        let status = Ok::<_, std::io::Error>(self.status.lock().unwrap().clone());
        #[cfg(not(test))]
        let status = link::tailscale_json(&["status", "--json"]).await;
        read_tailnet(&status.map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => "Tailscale is not installed on this computer.",
            _ => "Tailscale does not answer on this computer.",
        })?)
    }

    /// Decides whether a request at the door comes from another device of the user.
    async fn admit(
        &self,
        door: SocketAddr,
        from: IpAddr,
        headers: &HeaderMap,
    ) -> Result<Visitor, &'static str> {
        const NOT_OURS: &str = "This is only for N4TSULINK on the same person's devices.";
        let text = |name: &str| headers.get(name).and_then(|value| value.to_str().ok());
        // A web page sends an origin, or a host name that it had pointed here.
        if headers.contains_key(header::ORIGIN) || text("host") != Some(door.to_string().as_str()) {
            return Err(NOT_OURS);
        }
        let (desk, ticket) = text(TICKET)
            .and_then(|ticket| ticket.split_once(' '))
            .and_then(|(desk, ticket)| Some((desk.parse::<u16>().ok()?, ticket)))
            .filter(|(_, ticket)| ticket.len() == 32 && is_hex(ticket))
            .ok_or(NOT_OURS)?;
        if !self.is_on() {
            return Err("The bridge is off in N4TSULINK on this device.");
        }
        let tailnet = self.tailnet().await.map_err(|_| NOT_OURS)?;
        let device = tailnet
            .others
            .into_iter()
            .find(|device| device.addresses.contains(&from))
            .ok_or(NOT_OURS)?;
        if !confirmed(door.ip(), (from, desk).into(), ticket).await {
            return Err(
                "This device could not check back with yours. A firewall on yours may block it.",
            );
        }
        Ok(Visitor {
            device: device.name,
            desk,
        })
    }

    /// Opens the desk if needed, and hands out a ticket for one request.
    async fn ticket(&self, own: IpAddr) -> Result<Ticket> {
        let mut desk = self.desk.lock().await;
        let usable = match &*desk {
            Some(desk) => desk.address.ip() == own && is_open(desk.address).await,
            None => false,
        };
        if !usable {
            // Any free port will do, because each ticket says where to ask.
            let listener = TcpListener::bind((own, 0)).await?;
            let address = listener.local_addr()?;
            let router = Router::new()
                .fallback(confirm)
                .with_state(Arc::clone(&self.tickets));
            let task = tokio::spawn(async move {
                let _ = axum::serve(listener, router).await;
            });
            *desk = Some(Desk { address, task });
        }
        let port = desk.as_ref().expect("the desk is open").address.port();
        let text = link::random_hex::<16>()?;
        self.tickets.lock().unwrap().insert(text.clone());
        Ok(Ticket {
            header: format!("{port} {text}"),
            text,
            valid: Arc::clone(&self.tickets),
        })
    }

    async fn send(
        &self,
        own: IpAddr,
        device: &Device,
        method: Method,
        path: &str,
        body: &str,
        limit: Duration,
    ) -> Result<(StatusCode, Vec<u8>), Trouble> {
        let ticket = self.ticket(own).await.map_err(|_| Trouble::Unsent)?;
        let request = client(own, limit)
            .map_err(|_| Trouble::Unsent)?
            .request(method, format!("http://{}{path}", device.door()))
            .header(TICKET, &ticket.header)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT, "application/json, text/event-stream")
            .body(body.to_owned());
        let mut reply = request.send().await.map_err(|error| {
            if error.is_connect() {
                Trouble::Unsent
            } else {
                Trouble::Lost
            }
        })?;
        let mut content = Vec::new();
        while let Some(part) = reply.chunk().await.map_err(|_| Trouble::Lost)? {
            content.extend_from_slice(&part);
            if content.len() > LARGEST_REPLY {
                return Err(Trouble::Lost);
            }
        }
        if reply.status() == StatusCode::FORBIDDEN {
            let reason = String::from_utf8_lossy(&content);
            return Err(Trouble::Refused(reason.chars().take(300).collect()));
        }
        Ok((reply.status(), content))
    }

    /// Finds out which devices can be used now.
    pub async fn survey(self: &Arc<Self>) -> Devices {
        let tailnet = self.tailnet().await?;
        let own = tailnet.this.address();
        let knocks: Vec<_> = tailnet
            .others
            .iter()
            .cloned()
            .map(|device| {
                let bridge = Arc::clone(self);
                tokio::spawn(async move {
                    let reach = bridge.knock(own, &device).await;
                    (device, reach)
                })
            })
            .collect();
        let mut found = Vec::new();
        for knock in knocks {
            found.extend(knock.await);
        }
        Ok((tailnet.this.name, found))
    }

    /// The same in words, for apps and for the command line.
    pub async fn list(self: &Arc<Self>, folders: &Folders) -> String {
        let found = if self.is_on() {
            self.survey().await
        } else {
            Err("The user has turned the bridge to other devices off in N4TSULINK.".into())
        };
        let (name, devices, note) = match found {
            Ok((name, devices)) if devices.is_empty() => {
                let note = "There are no other computers on this Tailscale account.".into();
                (name, devices, note)
            }
            Ok((name, devices)) => (name, devices, String::new()),
            Err(reason) => (computer_name(), Vec::new(), reason),
        };
        let mut list = format!(
            "{name}: this computer, {}, works in {}\n",
            system_name(),
            describe(&folders.found().await)
        );
        for (device, reach) in devices {
            let state = match reach {
                Reach::Ready(hello) => format!(
                    "ready, {}, N4TSULINK {}, works in {}",
                    hello.system,
                    hello.version,
                    describe(&hello.folders)
                ),
                Reach::Offline => "offline".into(),
                Reach::Closed => "not answering. The user has to wake it up and open N4TSULINK there, version 0.2.0 or newer, with the bridge on.".into(),
                Reach::Refused(reason) => format!("refuses this computer. {reason}"),
            };
            list.push_str(&format!("{}: {state}\n", device.name));
        }
        list + &note
    }

    async fn knock(&self, own: IpAddr, device: &Device) -> Reach {
        if !device.online {
            return Reach::Offline;
        }
        let limit = Duration::from_secs(8);
        let reply = self.send(own, device, Method::GET, "/hello", "", limit);
        match reply.await {
            Ok((StatusCode::OK, content)) => {
                Reach::Ready(serde_json::from_slice(&content).unwrap_or_default())
            }
            Err(Trouble::Refused(reason)) => Reach::Refused(reason),
            Ok(_) | Err(Trouble::Unsent | Trouble::Lost) => Reach::Closed,
        }
    }

    /// The device that an app named, or none when it means this computer.
    pub async fn find(&self, name: &str) -> Result<Option<(IpAddr, Device)>, String> {
        let here = computer_name().eq_ignore_ascii_case(name.trim());
        let tailnet = if self.is_on() {
            self.tailnet().await
        } else {
            Err("The user has turned the bridge off in N4TSULINK on this computer, so apps can use only this one. Leave out device.".into())
        };
        let tailnet = match tailnet {
            Err(_) if here => return Ok(None),
            tailnet => tailnet?,
        };
        if tailnet.this.is_called(name) {
            return Ok(None);
        }
        let own = tailnet.this.address();
        let device = tailnet.others.iter().find(|device| device.is_called(name));
        let Some(device) = device else {
            let known: Vec<_> = std::iter::once(&tailnet.this)
                .chain(&tailnet.others)
                .map(|device| device.name.as_str())
                .collect();
            return Err(format!(
                "The user has no device called {name:?}. These are theirs: {}.",
                known.join(", ")
            ));
        };
        Ok(Some((own, device.clone())))
    }

    /// Runs a tool on another device, whose own rules apply.
    pub async fn call(
        &self,
        own: IpAddr,
        device: &Device,
        tool: &str,
        arguments: JsonObject,
    ) -> Result<Result<CallToolResult, String>, ErrorData> {
        let leaving = self.leaving.lock().unwrap().clone();
        if tool == "run_command" {
            let mut visited = self.visited.lock().unwrap();
            visited.insert(device.name.clone(), device.clone());
        }
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": tool, "arguments": arguments}});
        let body = body.to_string();
        let sent = self.send(own, device, Method::POST, "/mcp", &body, LONGEST_CALL);
        let reply = tokio::select! {
            reply = sent => reply,
            () = leaving.cancelled() => return Ok(Err("The user went offline.".into())),
        };
        let name = &device.name;
        Ok(Err(match reply {
            Ok((_, content)) => {
                let reply: Value = serde_json::from_slice(&content).unwrap_or_default();
                if let Ok(error) = serde_json::from_value(reply["error"].clone()) {
                    return Err(error);
                }
                match serde_json::from_value(reply["result"].clone()) {
                    Ok(result) => return Ok(Ok(result)),
                    Err(_) => format!(
                        "{name} sent an answer that makes no sense here. Ask the user to install the same version of N4TSULINK on both devices."
                    ),
                }
            }
            Err(Trouble::Unsent) if !device.online => format!(
                "{name} is offline. Ask the user to turn it on and to connect Tailscale there."
            ),
            Err(Trouble::Unsent) => format!(
                "N4TSULINK does not answer on {name}. Ask the user to wake that device up and open N4TSULINK there, version 0.2.0 or newer, with the bridge on."
            ),
            Err(Trouble::Refused(reason)) => format!("{name} refused this. {reason}"),
            Err(Trouble::Lost) => format!(
                "Lost {name} in the middle of this call. It may have gone to sleep or offline. What you asked for may have happened or not, so check before you try again. A command that started keeps running there; list_commands shows it."
            ),
        }))
    }

    /// Ends what apps of this computer left running on other devices.
    pub async fn leave(self: &Arc<Self>) {
        std::mem::take(&mut *self.leaving.lock().unwrap()).cancel();
        let visited = std::mem::take(&mut *self.visited.lock().unwrap());
        if visited.is_empty() {
            return;
        }
        let Ok(tailnet) = self.tailnet().await else {
            return;
        };
        let own = tailnet.this.address();
        let mut goodbyes = JoinSet::new();
        for device in visited.into_values() {
            let bridge = Arc::clone(self);
            goodbyes.spawn(async move {
                let limit = Duration::from_secs(4);
                let goodbye = bridge.send(own, &device, Method::POST, "/leave", "", limit);
                let _ = goodbye.await;
            });
        }
        goodbyes.join_all().await;
    }
}

enum Trouble {
    /// Nothing has reached the other device.
    Unsent,
    Lost,
    Refused(String),
}

fn is_hex(text: &str) -> bool {
    text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn client(own: IpAddr, limit: Duration) -> reqwest::Result<reqwest::Client> {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        // Without Tailscale this address is gone, so nothing can leave over another network.
        .local_address(own)
        .connect_timeout(Duration::from_secs(5))
        .timeout(limit)
        // Notices within half a minute that the other device went to sleep.
        .tcp_keepalive(Duration::from_secs(8))
        .tcp_keepalive_interval(Duration::from_secs(4))
        .tcp_keepalive_retries(4)
        .build()
}

async fn is_open(address: SocketAddr) -> bool {
    let connected = timeout(Duration::from_secs(2), TcpStream::connect(address)).await;
    matches!(connected, Ok(Ok(_)))
}

fn confirmation(ticket: &str) -> String {
    format!("N4TSULINK sent {ticket}")
}

/// Answers other devices at the desk.
async fn confirm(State(tickets): State<Tickets>, request: Request) -> Response {
    let ticket = request.uri().path().trim_start_matches('/');
    if tickets.lock().unwrap().contains(ticket) {
        confirmation(ticket).into_response()
    } else {
        StatusCode::NOT_FOUND.into_response()
    }
}

/// Asks the sender's desk about a ticket.
async fn confirmed(own: IpAddr, desk: SocketAddr, ticket: &str) -> bool {
    let expected = confirmation(ticket);
    let ask = async {
        let request = client(own, Duration::from_secs(5))?.get(format!("http://{desk}/{ticket}"));
        let reply = request.send().await?.error_for_status()?;
        // Whatever else answers there must not get to send much.
        if reply.content_length() != Some(expected.len() as u64) {
            return Ok(false);
        }
        reqwest::Result::Ok(reply.text().await? == expected)
    };
    ask.await.unwrap_or(false)
}

async fn answer(
    State((shared, door)): State<(Arc<Shared>, SocketAddr)>,
    ConnectInfo(from): ConnectInfo<SocketAddr>,
    request: Request,
) -> Response {
    let refuse = |status: StatusCode, reason: &'static str| {
        (status, [(header::CONNECTION, "close")], reason).into_response()
    };
    let admitted = shared.bridge.admit(door, from.ip(), request.headers());
    let visitor = match admitted.await {
        Ok(visitor) => visitor,
        Err(reason) => return refuse(StatusCode::FORBIDDEN, reason),
    };
    match (request.method(), request.uri().path()) {
        (&Method::GET, "/hello") => {
            let hello = Hello {
                version: env!("CARGO_PKG_VERSION").into(),
                system: system_name(),
                folders: shared.folders.found().await,
            };
            serde_json::to_string(&hello)
                .unwrap_or_default()
                .into_response()
        }
        (&Method::POST, "/mcp") => {
            let server = link::server(Computer::visited_by(shared, visitor));
            server.handle(request).await.map(Body::new)
        }
        (&Method::POST, "/leave") => {
            shared.end(|from| from == Some(&visitor)).await;
            StatusCode::NO_CONTENT.into_response()
        }
        _ => refuse(StatusCode::NOT_FOUND, "There is nothing here."),
    }
}

async fn open_door(address: SocketAddr, shared: Arc<Shared>) -> std::io::Result<Desk> {
    let listener = TcpListener::bind(address).await?;
    let router = Router::new()
        .fallback(answer)
        .with_state((shared, address))
        .into_make_service_with_connect_info::<SocketAddr>();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    Ok(Desk { address, task })
}

/// Keeps this computer open to the user's other devices until `stop` is cancelled.
pub async fn keep_open(shared: Arc<Shared>, stop: CancellationToken) {
    let bridge = Arc::clone(&shared.bridge);
    let set = |door| *bridge.door.lock().unwrap() = door;
    let mut door: Option<Desk> = None;
    while !stop.is_cancelled() {
        let mut pause = 15;
        if bridge.is_on() {
            match bridge.tailnet().await {
                Ok(tailnet) => {
                    let address = tailnet.this.door();
                    let usable = match &door {
                        Some(door) => door.address == address && is_open(address).await,
                        None => false,
                    };
                    if !usable {
                        // The old one must be gone first, because it may hold the same address.
                        if let Some(old) = door.take() {
                            old.task.abort();
                            sleep(Duration::from_millis(50)).await;
                        }
                        match open_door(address, Arc::clone(&shared)).await {
                            Ok(open) => door = Some(open),
                            Err(error) => {
                                pause = 5;
                                set(Door::Stuck(match error.kind() {
                                    std::io::ErrorKind::AddrInUse => "Another N4TSULINK on this computer already answers your other devices.".into(),
                                    _ => format!("Could not open the bridge: {error}"),
                                }));
                            }
                        }
                    }
                    if door.is_some() {
                        set(Door::Open);
                    }
                }
                Err(reason) => {
                    // Commands go on, because the connection may be back in a moment.
                    door = None;
                    pause = 5;
                    set(Door::Stuck(reason));
                }
            }
        } else {
            door = None;
            set(Door::Closed);
            shared.end(|from| from.is_some()).await;
        }
        tokio::select! {
            () = stop.cancelled() => {}
            () = bridge.switched.notified() => {}
            () = sleep(Duration::from_secs(pause)) => {}
        }
    }
    drop(door);
    set(Door::Closed);
    shared.end(|from| from.is_some()).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        activity::Via,
        permissions::{Kind, Rule, Rules},
    };

    const NAMES: [&str; 9] = [
        "alpha", "beta", "gamma", "friend", "shared", "server", "phone", "ingress", "empty",
    ];

    fn address(net: u8, name: &str) -> IpAddr {
        let number = NAMES.iter().position(|known| *known == name).unwrap() as u8;
        [127, 9, net, number + 1].into()
    }

    /// What Tailscale says on the device `this`. Every test has a network of its own, `net`.
    fn status(net: u8, this: &str) -> Value {
        let node = |name: &str| {
            json!({
                "DNSName": format!("{name}.example.ts.net."),
                "HostName": "alpha",
                "OS": if name == "phone" { "android" } else { "linux" },
                "UserID": match name { "friend" => 8, "ingress" => 9, _ => 7 },
                "TailscaleIPs": [address(net, name).to_string(), "fd7a::1"],
                "Online": name != "gamma",
                "Tags": if name == "server" { json!(["tag:web"]) } else { Value::Null },
                "ShareeNode": matches!(name, "shared" | "ingress"),
            })
        };
        let peers: JsonObject = NAMES
            .iter()
            .filter(|name| **name != this)
            .map(|name| ((*name).to_owned(), node(name)))
            .collect();
        json!({"BackendState": "Running", "Self": node(this), "Peer": peers})
    }

    fn device(net: u8, name: &str, shared: Shared) -> Arc<Shared> {
        *shared.bridge.status.lock().unwrap() = status(net, name);
        Arc::new(shared)
    }

    /// The bridge of a device that is there, with N4TSULINK open.
    async fn open(net: u8, name: &str, shared: Shared) -> Arc<Shared> {
        let shared = device(net, name, shared);
        tokio::spawn(keep_open(Arc::clone(&shared), CancellationToken::new()));
        until(|| matches!(shared.bridge.door(), Door::Open)).await;
        shared
    }

    async fn until(done: impl Fn() -> bool) {
        let wait = async {
            while !done() {
                sleep(Duration::from_millis(10)).await;
            }
        };
        timeout(Duration::from_secs(20), wait)
            .await
            .expect("in time");
    }

    /// An app that has the link of one device.
    #[derive(Clone)]
    struct App(String);

    impl App {
        async fn new(shared: &Arc<Shared>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/mcp", listener.local_addr().unwrap());
            let router = link::router("secret", Arc::clone(shared));
            tokio::spawn(async move { axum::serve(listener, router).await });
            Self(url)
        }

        async fn send(&self, tool: &str, arguments: Value) -> Value {
            let reply = reqwest::Client::new()
                .post(&self.0)
                .bearer_auth("secret")
                .header("accept", "application/json, text/event-stream")
                .json(&call(tool, arguments))
                .send();
            reply.await.unwrap().json().await.unwrap()
        }

        /// The text of the answer, or of the error.
        async fn ask(&self, tool: &str, arguments: Value) -> Result<String, String> {
            let reply = self.send(tool, arguments).await;
            let text = reply["result"]["content"][0]["text"].as_str();
            let text = text.unwrap_or_else(|| panic!("{reply}")).to_owned();
            if reply["result"]["isError"] == true {
                Err(text)
            } else {
                Ok(text)
            }
        }

        async fn run(&self, device: &str, command: &str, wait: u64) -> Result<String, String> {
            let arguments = json!({"device": device, "command": command, "wait_seconds": wait, "interactive": true});
            self.ask("run_command", arguments).await
        }
    }

    fn call(tool: &str, arguments: Value) -> Value {
        json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": tool, "arguments": arguments}})
    }

    fn id(started: &str) -> u64 {
        let id = started
            .strip_prefix("Still running, id ")
            .and_then(|rest| rest.split_once(". Name this device again"));
        id.expect(started).0.parse().unwrap()
    }

    const WAITS: &str = if cfg!(windows) {
        "echo ready; Start-Sleep 60"
    } else {
        "echo ready; cat; sleep 60"
    };

    #[test]
    fn only_own_computers_count() {
        let tailnet = read_tailnet(&status(0, "alpha")).unwrap();
        assert_eq!(tailnet.this.name, "alpha");
        let others: Vec<_> = tailnet.others.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(others, ["beta", "empty", "gamma"]);

        // Devices with a tag share one owner, but not one person.
        assert!(read_tailnet(&status(0, "server")).is_err());
        for (key, value) in [
            ("BackendState", json!("Stopped")),
            ("Self", json!({})),
            ("Self", Value::Null),
        ] {
            let mut status = status(0, "alpha");
            status[key] = value;
            assert!(read_tailnet(&status).is_err());
        }
        assert!(read_tailnet(&Value::Null).is_err());
        let mut nobody = status(0, "alpha");
        nobody["Self"]["UserID"] = json!(0);
        nobody["Peer"]["beta"]["UserID"] = json!(0);
        assert!(read_tailnet(&nobody).is_err());
        let mut borrowed = status(0, "alpha");
        borrowed["Peer"]["beta"]["AltSharerUserID"] = json!(8);
        assert_eq!(read_tailnet(&borrowed).unwrap().others.len(), 2);
    }

    #[tokio::test]
    async fn one_link_reaches_every_device() {
        let alpha = open(1, "alpha", Shared::allowing_all()).await;
        let beta = open(1, "beta", Shared::allowing_all()).await;
        let app = App::new(&alpha).await;

        let list = app.ask("list_devices", json!({})).await.unwrap();
        let lines: Vec<_> = list.lines().collect();
        assert!(lines[0].starts_with("alpha: this computer"), "{list}");
        assert!(lines[1].starts_with("beta: ready, "), "{list}");
        assert!(lines[2].starts_with("empty: not answering"), "{list}");
        assert_eq!(lines[3], "gamma: offline");
        assert_eq!(lines.len(), 4);

        for (name, on_alpha, on_beta) in [("BETA", 1, 1), ("alpha", 2, 1), (" beta ", 3, 2)] {
            let reply = app.run(name, "echo hello", 20).await.unwrap();
            assert_eq!(reply.trim_end(), "Exit code 0\nhello");
            // Alpha also lists that an app asked for the devices.
            assert_eq!(alpha.activity.lock().unwrap().all().len(), on_alpha + 1);
            assert_eq!(beta.activity.lock().unwrap().all().len(), on_beta);
        }
        let via = |shared: &Shared| {
            let activity = shared.activity.lock().unwrap();
            let activity = activity.all();
            assert_eq!(activity[0].tool, "run_command");
            assert_eq!(activity[0].detail, "echo hello");
            match activity[0].via.as_ref().unwrap() {
                Via::From(name) => format!("from {name}"),
                Via::On(name) => format!("on {name}"),
            }
        };
        assert_eq!(via(&alpha), "on beta");
        assert_eq!(via(&beta), "from alpha");

        for (name, expected) in [
            ("friend", "no device called"),
            ("phone", "no device called"),
            ("", "no device called"),
            ("gamma", "gamma is offline"),
            ("empty", "does not answer on empty"),
        ] {
            let error = app.run(name, "echo no", 20).await.unwrap_err();
            assert!(error.contains(expected), "{error}");
        }
        assert!(lines[1].ends_with("works in the home folder"), "{list}");
        // Older and newer versions may say less or more about themselves.
        for (hello, version) in [("{}", ""), (r#"{"version":"9","more":[1]}"#, "9")] {
            assert_eq!(
                serde_json::from_str::<Hello>(hello).unwrap().version,
                version
            );
        }
        // Mistakes in a call come back the same way as for this computer.
        for tool in ["read_file", "no_such_tool"] {
            let here = app.send(tool, json!({})).await;
            let there = app.send(tool, json!({"device": "beta"})).await;
            assert!(here["error"].is_object() || here["result"]["isError"] == true);
            assert_eq!(here, there);
        }
        let reply = app.send("computer_info", json!({"device": 5})).await;
        assert!(reply["error"]["message"].is_string(), "{reply}");
    }

    #[tokio::test]
    async fn each_device_keeps_its_own_permissions() {
        let alpha = open(2, "alpha", Shared::allowing_all()).await;
        let mut rules = Rules::default();
        rules.set(Kind::Read, Rule::Block);
        let beta = open(
            2,
            "beta",
            Shared::new(rules, Folders::default(), true, false),
        )
        .await;
        let app = App::new(&alpha).await;

        let folder = json!({"device": "beta", "path": "~"});
        let blocked = app.ask("list_folder", folder).await.unwrap_err();
        assert!(blocked.contains("blocked"), "{blocked}");
        let nobody = app.run("beta", "echo no", 20).await.unwrap_err();
        assert!(nobody.contains("without a window"), "{nobody}");
        assert!(
            beta.activity
                .lock()
                .unwrap()
                .all()
                .iter()
                .all(|entry| entry.refused)
        );

        beta.permissions.ask_with(|| {});
        for allowed in [true, false] {
            let asking = app.clone();
            let run = tokio::spawn(async move { asking.run("beta", "echo yes", 20).await });
            until(|| beta.permissions.next().is_some()).await;
            let (question, _) = beta.permissions.next().unwrap();
            assert_eq!(question.from.unwrap().device, "alpha");
            assert!(question.text.ends_with("echo yes"));
            assert!(alpha.permissions.next().is_none());
            assert!(
                alpha.idle().is_none() && beta.idle().is_none(),
                "a question waits"
            );
            beta.permissions.answer(question.id, allowed);
            assert_eq!(run.await.unwrap().is_ok(), allowed);
        }

        // The question goes away when the app gives up, and when the first device goes offline.
        let asking = app.clone();
        let run = tokio::spawn(async move { asking.run("beta", "echo late", 20).await });
        until(|| beta.permissions.next().is_some()).await;
        run.abort();
        until(|| beta.permissions.next().is_none()).await;
        let run = tokio::spawn(async move { app.run("beta", "echo late", 20).await });
        until(|| beta.permissions.next().is_some()).await;
        alpha.end_own().await;
        assert!(run.await.unwrap().is_err());
        until(|| beta.permissions.next().is_none()).await;
    }

    #[tokio::test]
    async fn strangers_stay_out() {
        let beta = open(3, "beta", Shared::allowing_all()).await;
        let door = SocketAddr::new(address(3, "beta"), PORT);
        let knock = async |from: &str, ticket: Option<String>, more: &[(&str, &str)]| -> u16 {
            let mut request = client(address(3, from), Duration::from_secs(10))
                .unwrap()
                .post(format!("http://{door}/mcp"))
                .header("accept", "application/json, text/event-stream")
                .header("content-type", "application/json")
                .body(call("run_command", json!({"command": "echo in"})).to_string());
            if let Some(ticket) = ticket {
                request = request.header(TICKET, ticket);
            }
            for (name, value) in more {
                request = request.header(*name, *value);
            }
            request.send().await.unwrap().status().as_u16()
        };
        let sender = Bridge::default();
        for (from, expected) in [
            ("alpha", 200),
            ("beta", 403),
            ("friend", 403),
            ("shared", 403),
            ("server", 403),
            ("phone", 403),
            ("ingress", 403),
        ] {
            let ticket = sender.ticket(address(3, from)).await.unwrap();
            let header = ticket.header.clone();
            assert_eq!(knock(from, Some(header), &[]).await, expected, "{from}");
        }
        // Headers that proxies and Tailscale itself set prove nothing here.
        let alpha = address(3, "alpha").to_string();
        let ticket = sender.ticket(address(3, "friend")).await.unwrap();
        let forged = [
            ("x-forwarded-for", alpha.as_str()),
            ("x-real-ip", alpha.as_str()),
            ("forwarded", "for=alpha"),
            ("tailscale-user-login", "owner@example.com"),
            ("tailscale-user-name", "Owner"),
        ];
        assert_eq!(
            knock("friend", Some(ticket.header.clone()), &forged).await,
            403
        );

        // From the right address, but not from N4TSULINK there.
        let ticket = sender.ticket(address(3, "alpha")).await.unwrap();
        let good = Some(ticket.header.clone());
        assert_eq!(
            knock("alpha", good.clone(), &[("origin", "http://a.example")]).await,
            403
        );
        assert_eq!(
            knock("alpha", good.clone(), &[("origin", "null")]).await,
            403
        );
        assert_eq!(
            knock("alpha", good.clone(), &[("host", "a.example:17426")]).await,
            403
        );
        assert_eq!(knock("alpha", None, &[]).await, 403);
        let (desk, text) = ticket.header.split_once(' ').unwrap();
        let echo = TcpListener::bind((address(3, "alpha"), 0)).await.unwrap();
        let echo_port = echo.local_addr().unwrap().port();
        // Answers everything, as some web servers do, repeats it, and even gets the length right.
        let length = confirmation(text).len();
        let router = Router::new()
            .fallback(async move |request: Request| format!("{:<length$}", request.uri().path()));
        tokio::spawn(async move { axum::serve(echo, router).await });
        for ticket in [
            String::new(),
            text.to_owned(),
            format!("{desk} "),
            format!("{desk} {}", "0".repeat(32)),
            format!("{desk} ../{}", &text[..29]),
            format!("{desk} {text}0"),
            format!("{echo_port} {text}"),
            format!("1 {text}"),
            format!("99999 {text}"),
        ] {
            assert_eq!(
                knock("alpha", Some(ticket.clone()), &[]).await,
                403,
                "{ticket}"
            );
        }
        assert_eq!(knock("alpha", good.clone(), &[]).await, 200);
        drop(ticket);
        assert_eq!(knock("alpha", good, &[]).await, 403, "a used ticket");

        // Only alpha's two good requests did anything.
        assert_eq!(beta.activity.lock().unwrap().all().len(), 2);

        // Without Tailscale, nobody can be told apart.
        *beta.bridge.status.lock().unwrap() = json!({"BackendState": "Stopped"});
        let ticket = sender.ticket(address(3, "alpha")).await.unwrap();
        assert_eq!(knock("alpha", Some(ticket.header.clone()), &[]).await, 403);
    }

    #[tokio::test]
    async fn the_public_link_does_not_take_tickets() {
        let alpha = open(4, "alpha", Shared::allowing_all()).await;
        let app = App::new(&alpha).await;
        let sender = Bridge::default();
        let ticket = sender.ticket(address(4, "beta")).await.unwrap();
        let reply = reqwest::Client::new()
            .post(&app.0)
            .header(TICKET, &ticket.header)
            .body(call("run_command", json!({"command": "echo in"})).to_string())
            .send();
        assert_eq!(reply.await.unwrap().status(), 401);
        assert!(alpha.activity.lock().unwrap().all().is_empty());
    }

    #[tokio::test]
    async fn calls_do_not_go_in_circles() {
        let alpha = open(5, "alpha", Shared::allowing_all()).await;
        let beta = open(5, "beta", Shared::allowing_all()).await;
        let to = beta.bridge.tailnet().await.unwrap().this;
        for (tool, arguments) in [
            ("computer_info", json!({"device": "alpha"})),
            ("computer_info", json!({"device": "beta"})),
            (
                "run_command",
                json!({"device": "gamma", "command": "echo no"}),
            ),
            ("list_devices", json!({})),
        ] {
            let arguments = arguments.as_object().unwrap().clone();
            let own = address(5, "alpha");
            let refused = alpha.bridge.call(own, &to, tool, arguments).await;
            assert!(
                refused
                    .unwrap_err()
                    .message
                    .contains("does not pass calls on")
            );
        }
        assert!(beta.activity.lock().unwrap().all().is_empty());
    }

    #[tokio::test]
    async fn long_commands_work_across_the_bridge() {
        let alpha = open(6, "alpha", Shared::allowing_all()).await;
        let beta = open(6, "beta", Shared::allowing_all()).await;
        let (app, own) = (App::new(&alpha).await, App::new(&beta).await);
        let about =
            |id: u64| json!({"device": "beta", "id": id, "text": "typed\n", "wait_seconds": 1});
        let until_read = async |id: u64, text: &str| {
            for _ in 0..40 {
                if app
                    .ask("read_output", about(id))
                    .await
                    .unwrap()
                    .contains(text)
                {
                    return;
                }
            }
            panic!("{text:?} is missing");
        };

        assert!(beta.idle().is_some());
        let first = id(&app.run("beta", WAITS, 0).await.unwrap());
        assert!(beta.idle().is_none(), "a command runs");
        assert!(alpha.idle().is_some());
        until_read(first, "ready").await;
        if cfg!(unix) {
            let typed = app.ask("send_input", about(first)).await.unwrap();
            if !typed.contains("typed") {
                until_read(first, "typed").await;
            }
        }
        let list = app.ask("list_commands", json!({"device": "beta"})).await;
        assert!(list.unwrap().contains(&first.to_string()));
        // The same id means nothing on the first device.
        let mut wrong = about(first);
        wrong["device"] = json!("alpha");
        let wrong = app.ask("stop_command", wrong).await.unwrap_err();
        assert!(wrong.contains("run on another device"), "{wrong}");
        let stopped = app.ask("stop_command", about(first)).await.unwrap();
        assert!(!stopped.starts_with("Still running"), "{stopped}");

        let many = if cfg!(windows) {
            "'x' * 200000"
        } else {
            "head -c 200000 /dev/zero | tr '\\0' x"
        };
        let reply = app.run("beta", many, 30).await.unwrap();
        assert!(reply.contains("earlier bytes left out") && reply.len() > 50_000);

        // Going offline ends what the link's apps left behind, and nothing else.
        app.run("beta", WAITS, 0).await.unwrap();
        let kept = own.ask("run_command", json!({"command": WAITS, "wait_seconds": 0}));
        let kept = kept.await.unwrap();
        let kept = kept
            .lines()
            .next()
            .unwrap()
            .strip_prefix("Still running, id ");
        alpha.end_own().await;
        let list = own.ask("list_commands", json!({})).await.unwrap();
        assert_eq!(list.lines().count(), 1, "{list}");
        assert!(list.starts_with(kept.unwrap()), "{list}");

        // So does turning the bridge off.
        app.run("beta", WAITS, 0).await.unwrap();
        *beta.bridge.on.lock().unwrap() = false;
        beta.bridge.switched.notify_one();
        until(|| matches!(beta.bridge.door(), Door::Closed)).await;
        beta.end(|from| from.is_some()).await;
        let list = own.ask("list_commands", json!({})).await.unwrap();
        assert_eq!(list.lines().count(), 1, "{list}");
        let closed = app.run("beta", "echo no", 20).await.unwrap_err();
        assert!(closed.contains("does not answer on beta"), "{closed}");
        beta.end_own().await;
    }

    #[tokio::test]
    async fn a_folder_that_is_switched_is_heard_of_at_once() {
        let alpha = open(9, "alpha", Shared::allowing_all()).await;
        let beta = open(9, "beta", Shared::allowing_all()).await;
        let app = App::new(&alpha).await;
        let root = std::env::temp_dir().join(format!("n4tsulink-switch-on-{}", std::process::id()));
        let (site, game) = (root.join("site"), root.join("game"));
        std::fs::create_dir_all(&site).unwrap();
        std::fs::create_dir_all(&game).unwrap();
        // What the app hears besides the answer itself.
        let note = async |device: &str, tool: &str, place: Option<&std::path::Path>| {
            let mut arguments = json!({"device": device, "command": "echo hi"});
            if let Some(place) = place {
                arguments["folder"] = json!(place);
                arguments["path"] = json!(place);
            }
            let reply = app.send(tool, arguments).await;
            let content = reply["result"]["content"].as_array().unwrap().clone();
            assert!(content.len() <= 2, "{reply}");
            content
                .get(1)
                .map(|note| note["text"].as_str().unwrap().to_owned())
        };
        assert_eq!(note("beta", "run_command", None).await, None);

        beta.folders.set(&[(&site, true), (&game, false)]);
        for device in ["beta", "alpha"] {
            let at_home = note(device, "run_command", None).await;
            assert_eq!(at_home.is_some(), device == "beta", "each has its own list");
        }
        assert_eq!(note("beta", "run_command", Some(&site)).await, None);
        assert_eq!(note("beta", "list_folder", Some(&site)).await, None);
        assert_eq!(note("beta", "list_commands", None).await, None);
        let outside = note("beta", "list_folder", Some(&game)).await.unwrap();
        assert!(outside.contains(site.to_str().unwrap()), "{outside}");
        assert!(!outside.contains(game.to_str().unwrap()), "{outside}");

        beta.folders.set(&[(&site, false), (&game, true)]);
        assert_eq!(note("beta", "run_command", Some(&game)).await, None);
        assert!(note("beta", "run_command", Some(&site)).await.is_some());
        let info = app.ask("computer_info", json!({"device": "beta"})).await;
        let info = info.unwrap();
        assert!(info.contains(game.to_str().unwrap()) && !info.contains(site.to_str().unwrap()));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn a_lost_device_is_reported() {
        let alpha = open(7, "alpha", Shared::allowing_all()).await;
        let app = App::new(&alpha).await;
        // Takes the call and then goes away, as a computer does that falls asleep.
        let door = SocketAddr::new(address(7, "beta"), PORT);
        let listener = TcpListener::bind(door).await.unwrap();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                stream.readable().await.unwrap();
                sleep(Duration::from_millis(100)).await;
            }
        });
        let lost = app.run("beta", "echo maybe", 20).await.unwrap_err();
        assert!(lost.contains("may have happened or not"), "{lost}");
    }

    #[tokio::test]
    async fn a_bridge_that_is_off_reaches_nothing() {
        let _beta = open(8, "beta", Shared::allowing_all()).await;
        let mut rules = Rules::default();
        rules.set(Kind::Run, Rule::Allow);
        let alpha = device(
            8,
            "alpha",
            Shared::new(rules, Folders::default(), false, false),
        );
        let app = App::new(&alpha).await;
        let off = app.run("beta", "echo no", 20).await.unwrap_err();
        assert!(off.contains("turned the bridge off"), "{off}");
        let list = app.ask("list_devices", json!({})).await.unwrap();
        assert!(list.contains("this computer") && !list.contains("beta"));
        let here = app.run(&computer_name(), "echo here", 20).await.unwrap();
        assert!(here.contains("here"));
    }
}
