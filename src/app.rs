//! The window.

use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use anyhow::{Result, anyhow};
use eframe::egui::{
    self, Align, CornerRadius, Frame, Id, Label, Layout, Margin, OpenUrl, Rect, Sense, Stroke, Ui,
    UiBuilder, pos2, vec2,
};
use tokio::{runtime::Runtime, task::JoinHandle};
use tokio_util::sync::CancellationToken;

use crate::{
    guides::{Guide, guides},
    link::{self, Address, Setup, State, Status},
    permissions::{Kind, Rule, Rules},
    theme::{self, BASE, CARD, CORAL, INK, MINT, MOON, MUTED, RAISED, WELL, strong, text},
    tools::{Shared, computer_name},
};

const APP_NAME: &str = "N4TSULINK";
const HIDDEN: &str = "••••••••";

pub fn open(runtime: Runtime) -> Result<()> {
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon/window.png"))?;
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(APP_NAME)
            .with_app_id("n4tsulink")
            .with_decorations(false)
            .with_inner_size([1000.0, 690.0])
            .with_min_inner_size([930.0, 600.0])
            .with_icon(icon),
        ..Default::default()
    };
    #[cfg(windows)]
    let options = {
        use eframe::egui_wgpu::{WgpuConfiguration, WgpuSetupCreateNew};

        // Virtual machines often have only one of these.
        let mut setup = WgpuSetupCreateNew::without_display_handle();
        setup.instance_descriptor.backends = wgpu::Backends::DX12 | wgpu::Backends::VULKAN;
        eframe::NativeOptions {
            renderer: eframe::Renderer::Wgpu,
            wgpu_options: WgpuConfiguration {
                wgpu_setup: setup.into(),
                ..Default::default()
            },
            ..options
        }
    };
    eframe::run_native(
        APP_NAME,
        options,
        Box::new(|cc| Ok(Box::new(App::new(&cc.egui_ctx, runtime)))),
    )
    .map_err(|error| anyhow!("Could not open the window: {error}"))
}

pub struct Step {
    pub done: bool,
    pub title: &'static str,
    pub text: &'static str,
    pub command: Option<String>,
    page: Option<(&'static str, &'static str)>,
}

pub fn setup_steps(setup: &Setup) -> Vec<Step> {
    let linux = cfg!(target_os = "linux");
    let command = |text: &str| linux.then(|| text.to_owned());
    let mut steps = vec![
        Step {
            done: setup.installed,
            title: "Install Tailscale",
            text: "Tailscale gives this computer its permanent address. The personal plan is free.",
            command: command(
                "sudo apt install -y curl && curl -fsSL https://tailscale.com/install.sh | sh",
            ),
            page: Some(("Open download page", "https://tailscale.com/download")),
        },
        Step {
            done: setup.signed_in,
            title: "Sign in to Tailscale",
            text: if linux {
                "Run this command, then open the page it shows and sign in."
            } else {
                "Open Tailscale from the Start menu and sign in."
            },
            command: command("sudo tailscale up"),
            page: None,
        },
    ];
    if linux {
        steps.push(Step {
            done: setup.allowed,
            title: "Let N4TSULINK use Tailscale",
            text: "Linux lets only administrators change Tailscale until you run this once.",
            command: command("sudo tailscale set --operator=$USER"),
            page: None,
        });
    }
    steps.push(Step {
        done: setup.funnel,
        title: "Turn on Funnel",
        text: "Funnel lets the internet reach your link. The first time you go online, Tailscale asks for your permission in the browser.",
        command: None,
        page: Some(("About Funnel", "https://tailscale.com/docs/features/tailscale-funnel")),
    });
    steps
}

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Setup,
    Apps,
    Permissions,
    Activity,
}

struct App {
    runtime: Runtime,
    secret: Result<String, String>,
    shared: Arc<Shared>,
    status: Status,
    setup: Arc<Mutex<Setup>>,
    online: Option<(CancellationToken, JoinHandle<()>)>,
    /// Chosen by the user. Until then, setup shows itself while it is unfinished.
    tab: Option<Tab>,
    guide: usize,
    copied: Option<(Id, Instant)>,
    replacing: bool,
    /// The question on screen, and since when.
    question: Option<(u64, Instant)>,
    problem: Option<String>,
}

impl App {
    fn new(ctx: &egui::Context, runtime: Runtime) -> Self {
        theme::install(ctx);
        let setup = Arc::<Mutex<Setup>>::default();
        let shared = Arc::new(Shared::new(Rules::load(), false));
        let window = ctx.clone();
        shared.permissions.ask_with(move || {
            use egui::{UserAttentionType, ViewportCommand};
            window.send_viewport_cmd(ViewportCommand::Minimized(false));
            window.send_viewport_cmd(ViewportCommand::RequestUserAttention(
                UserAttentionType::Critical,
            ));
            window.send_viewport_cmd(ViewportCommand::Focus);
            window.request_repaint();
        });
        let (latest, ctx) = (Arc::clone(&setup), ctx.clone());
        runtime.spawn(async move {
            loop {
                let found = link::check_setup().await;
                let ready = found.can_start() && found.funnel;
                let changed = *latest.lock().unwrap() != found;
                if changed {
                    *latest.lock().unwrap() = found;
                    ctx.request_repaint();
                }
                tokio::time::sleep(Duration::from_secs(if ready { 15 } else { 3 })).await;
            }
        });
        Self {
            runtime,
            secret: link::load_secret().map_err(|error| format!("{error:#}")),
            shared,
            status: Arc::new(Mutex::new(State::Offline)),
            setup,
            online: None,
            tab: None,
            guide: 0,
            copied: None,
            replacing: false,
            question: None,
            problem: None,
        }
    }

    fn go_online(&mut self, address: Address) {
        let before = self.online.take();
        let stop = CancellationToken::new();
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

    fn go_offline(&mut self) {
        if let Some((stop, _)) = &self.online {
            stop.cancel();
        }
    }

    fn copy_button(&mut self, ui: &mut Ui, label: &str, content: &str, main: bool) {
        let id = ui.id().with((label, content.len()));
        let recent = |(copied, at): &(Id, Instant)| *copied == id && at.elapsed().as_secs() < 2;
        let label = if self.copied.as_ref().is_some_and(recent) {
            "Copied"
        } else {
            label
        };
        if theme::button(ui, label, main).clicked() {
            ui.ctx().copy_text(content.to_owned());
            self.copied = Some((id, Instant::now()));
        }
    }

    fn pass(&mut self, ui: &mut Ui, state: &State, address: Option<&Address>) {
        const STUB: f32 = 56.0;
        const TEAR: f32 = 18.0;
        let online = matches!(state, State::Online(_));
        let space = ui.max_rect();
        let whole = ui
            .ctx()
            .animate_bool_with_time(ui.id().with("tear"), online, 0.35);
        let rect = Rect::from_min_size(space.min, space.size() - vec2(TEAR * 0.35, TEAR));
        let (stub, body) = theme::pass(ui.painter(), rect, STUB, TEAR * (1.0 - whole));

        ui.scope_builder(UiBuilder::new().max_rect(stub), |ui| {
            ui.with_layout(
                Layout::centered_and_justified(egui::Direction::TopDown),
                |ui| {
                    let (name, dot) = match state {
                        State::Offline => ("Offline", MUTED),
                        State::Starting(_) => ("Connecting", MOON),
                        State::NeedsApproval(_) => ("Needs you", CORAL),
                        State::Online(_) => ("Online", MINT),
                        State::Failed(_) => ("Offline", CORAL),
                    };
                    let pill = Rect::from_center_size(stub.center(), vec2(126.0, 28.0));
                    ui.painter().rect_filled(pill, 14, CARD);
                    ui.painter()
                        .circle_filled(pill.left_center() + vec2(18.0, 0.0), 4.0, dot);
                    ui.put(
                        pill.translate(vec2(8.0, 0.0)),
                        Label::new(strong(name, 12.5, INK)),
                    );
                },
            );
        });

        let inside = body.shrink2(vec2(20.0, 18.0));
        ui.scope_builder(UiBuilder::new().max_rect(inside), |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.label(text("Computer", 12.5, RAISED));
                    let name = strong(computer_name(), 19.0, CARD);
                    ui.set_max_width(200.0);
                    ui.add(Label::new(name).truncate());
                });
                ui.with_layout(Layout::top_down(Align::Max), |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    let (label, value) = match state {
                        State::Online(since) => ("Online for", duration(since.elapsed())),
                        _ => ("Apps can connect", "No".into()),
                    };
                    ui.label(text(label, 12.5, RAISED));
                    ui.label(strong(value, 19.0, CARD));
                });
            });
        });
        let panel = inside.with_min_y(inside.top() + 54.0);
        ui.painter().rect_filled(panel, 22, CARD);
        ui.scope_builder(UiBuilder::new().max_rect(panel.shrink(16.0)), |ui| {
            self.link(ui, address);
        });
    }

    fn link(&mut self, ui: &mut Ui, address: Option<&Address>) {
        let Some(address) = address else {
            let message = match &self.secret {
                Ok(_) => "Your link appears here after setup.",
                Err(error) => error,
            };
            ui.label(text(message, 13.0, MUTED));
            return;
        };
        if self.replacing {
            ui.label(strong("Replace your link?", 14.0, INK));
            ui.label(text(
                "The old link stops working. Every app needs the new one.",
                12.5,
                MUTED,
            ));
            at_bottom(ui, |ui| {
                if theme::button(ui, "Replace link", true).clicked() {
                    self.secret = link::new_secret().map_err(|error| format!("{error:#}"));
                    self.replacing = false;
                    let connected = self.online.as_ref().is_some_and(|(_, t)| !t.is_finished());
                    if let (true, Ok(secret)) = (connected, &self.secret) {
                        self.go_online(Address {
                            host: address.host.clone(),
                            secret: secret.clone(),
                        });
                    }
                }
                if theme::button(ui, "Keep it", false).clicked() {
                    self.replacing = false;
                }
            });
            return;
        }
        ui.label(text("Your link", 12.5, MUTED));
        let shown = address.url().replace(&address.secret, HIDDEN);
        ui.label(text(shown, 13.5, INK));
        at_bottom(ui, |ui| {
            self.copy_button(ui, "Copy link", &address.url(), true);
            if theme::button(ui, "Replace", false).clicked() {
                self.replacing = true;
            }
        });
    }

    /// The dark track with the main button and its trail of arrows.
    fn switch(&mut self, ui: &mut Ui, state: &State, address: Option<&Address>) {
        let (track, _) = ui.allocate_exact_size(vec2(ui.available_width(), 62.0), Sense::hover());
        ui.painter().rect_filled(track, 31, WELL);
        let busy = matches!(state, State::Starting(_) | State::NeedsApproval(_));
        let online = matches!(state, State::Online(_));
        let time = ui.input(|input| input.time) as f32;
        for index in 0..6_u8 {
            let along = f32::from(index);
            let glow = if busy {
                0.25 + 0.75 * (0.5 + 0.5 * (along * 0.9 - time * 5.0).cos())
            } else if online {
                0.15
            } else {
                0.15 + along * 0.15
            };
            let center = pos2(track.right() - 106.0 + along * 14.0, track.center().y);
            theme::chevron(ui.painter(), center, 11.0, MOON.gamma_multiply(glow));
        }
        if busy {
            ui.ctx().request_repaint_after(Duration::from_millis(33));
        }
        let label = match (online, busy) {
            (true, _) => "Go offline",
            (_, true) => "Cancel",
            _ => "Go online",
        };
        let place = Rect::from_min_size(track.min + vec2(8.0, 8.0), vec2(170.0, 46.0));
        ui.scope_builder(UiBuilder::new().max_rect(place), |ui| {
            if !(online || busy || address.is_some()) {
                ui.disable();
            }
            let (fill, ink) = if online || busy || address.is_none() {
                (RAISED, INK)
            } else {
                (MOON, CARD)
            };
            if theme::pill(ui, label, fill, ink, place.size()).clicked() {
                match address {
                    Some(address) if !(online || busy) => self.go_online(address.clone()),
                    _ => self.go_offline(),
                }
            }
        });
    }

    fn notice(&mut self, ui: &mut Ui, state: &State, setup: &Setup) {
        let (color, title, detail): (_, &str, String) = match state {
            State::Offline if setup.checked && !setup.can_start() => (
                MOON,
                "Finish the setup first",
                "Follow the steps on the right. They check themselves off.".into(),
            ),
            State::Offline => (
                MUTED,
                "Nobody can reach this computer",
                "Go online when you want an app to use it.".into(),
            ),
            State::Starting(doing) => (
                MOON,
                doing,
                "The first time can take a few minutes.".into(),
            ),
            State::NeedsApproval(_) => (
                CORAL,
                "Allow Funnel in your browser",
                "Tailscale asks for this once. This window continues by itself.".into(),
            ),
            State::Online(_) => (
                MINT,
                "Apps with your link can use this computer",
                "They can do what you chose under Permissions. Closing this window also takes you offline."
                    .into(),
            ),
            State::Failed(error) => (CORAL, "Could not stay online", error.clone()),
        };
        Frame::new()
            .fill(CARD)
            .corner_radius(24)
            .inner_margin(Margin::same(18))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_top(|ui| {
                    let (dot, _) = ui.allocate_exact_size(vec2(14.0, 18.0), Sense::hover());
                    ui.painter().circle_filled(dot.center(), 4.5, color);
                    ui.vertical(|ui| {
                        ui.label(strong(title, 13.5, INK));
                        egui::ScrollArea::vertical()
                            .max_height((ui.available_height() - 50.0).max(40.0))
                            .show(ui, |ui| ui.label(text(detail, 12.5, MUTED)));
                        if let State::NeedsApproval(page) = state
                            && theme::button(ui, "Open Tailscale page", true).clicked()
                        {
                            ui.ctx().open_url(OpenUrl::new_tab(page));
                        }
                    });
                });
            });
    }

    fn setup(&mut self, ui: &mut Ui, setup: &Setup) {
        let steps = setup_steps(setup);
        if steps.iter().all(|step| step.done) {
            ui.label(strong("Everything is ready", 21.0, INK));
        } else {
            ui.label(strong("Set up your permanent link", 21.0, INK));
        }
        ui.add_space(4.0);
        for (index, step) in steps.iter().enumerate() {
            ui.horizontal_top(|ui| {
                theme::marker(ui, index + 1, step.done);
                ui.add_space(4.0);
                ui.vertical(|ui| {
                    ui.add_space(3.0);
                    ui.label(strong(
                        step.title,
                        14.5,
                        if step.done { MUTED } else { INK },
                    ));
                    if step.done {
                        return;
                    }
                    ui.label(text(step.text, 13.0, MUTED));
                    if let Some(command) = &step.command {
                        self.code(ui, "Copy command", command, command);
                    }
                    if let Some((label, page)) = step.page
                        && theme::button(ui, label, false).clicked()
                    {
                        ui.ctx().open_url(OpenUrl::new_tab(page));
                    }
                });
            });
            ui.add_space(8.0);
        }
    }

    fn code(&mut self, ui: &mut Ui, label: &str, content: &str, shown: &str) {
        Frame::new()
            .fill(WELL)
            .corner_radius(16)
            .inner_margin(Margin::same(14))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let code = text(shown, 12.5, INK).monospace();
                ui.add(Label::new(code).wrap());
                ui.add_space(4.0);
                self.copy_button(ui, label, content, true);
            });
    }

    fn apps(&mut self, ui: &mut Ui, address: Option<&Address>) {
        let example = Address {
            host: "your-computer.ts.net".into(),
            secret: HIDDEN.into(),
        };
        let executable = std::env::current_exe().unwrap_or_default();
        let guides = guides(address.unwrap_or(&example), &executable.to_string_lossy());
        ui.label(strong("Which app do you want to connect?", 21.0, INK));
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(7.0, 14.0);
            for (index, guide) in guides.iter().enumerate() {
                if capsule(ui, guide, index == self.guide) {
                    self.guide = index;
                }
            }
        });
        ui.add_space(12.0);
        self.guide(ui, &guides[self.guide], address);
    }

    fn guide(&mut self, ui: &mut Ui, guide: &Guide, address: Option<&Address>) {
        ui.label(strong(guide.name, 17.0, INK));
        ui.label(text(guide.about, 13.0, MUTED));
        ui.add_space(6.0);
        for (index, step) in guide.steps.iter().enumerate() {
            ui.horizontal_top(|ui| {
                theme::marker(ui, index + 1, false);
                ui.vertical(|ui| {
                    ui.add_space(5.0);
                    ui.label(text(step, 13.5, INK));
                });
            });
        }
        ui.add_space(6.0);
        let Some(address) = address else {
            ui.label(text(
                "Finish the setup to get what you need to paste here.",
                13.0,
                MOON,
            ));
            return;
        };
        for (label, content) in &guide.copy {
            ui.label(strong(*label, 13.0, MUTED));
            let shown = content.replace(&address.secret, HIDDEN);
            ui.push_id(label, |ui| self.code(ui, "Copy", content, &shown));
            ui.add_space(4.0);
        }
    }

    fn permissions(&mut self, ui: &mut Ui) {
        ui.label(strong("What may apps do?", 21.0, INK));
        ui.label(text(
            "You decide, whatever the app says. Ask shows you each request here and waits for your answer.",
            13.0,
            MUTED,
        ));
        ui.add_space(6.0);
        let rules = self.shared.permissions.rules();
        for kind in Kind::ALL {
            let about = match kind {
                Kind::Read => {
                    "Read files and list folders. This includes private files, such as saved keys."
                }
                Kind::Change => {
                    "Create, replace and edit files. This includes files that start programs when you sign in."
                }
                Kind::Run => {
                    "Run commands and type into them. A command can also read and change files, so Allow here opens everything."
                }
            };
            Frame::new()
                .fill(BASE)
                .corner_radius(24)
                .inner_margin(Margin::same(18))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let choices = [
                        (Rule::Allow, "Allow"),
                        (Rule::Ask, "Ask"),
                        (Rule::Block, "Block"),
                    ];
                    ui.horizontal(|ui| {
                        ui.label(strong(kind.name(), 15.0, INK));
                        // The width of the three choices.
                        ui.add_space(ui.available_width() - 220.0);
                        ui.push_id(kind.word(), |ui| {
                            if let Some(rule) = choose(ui, &choices, rules.get(kind)) {
                                self.set_rule(kind, rule);
                            }
                        });
                    });
                    ui.label(text(about, 12.5, MUTED));
                });
        }
        if let Some(problem) = &self.problem {
            ui.label(text(problem, 13.0, CORAL));
        }
    }

    fn set_rule(&mut self, kind: Kind, rule: Rule) {
        let saved = self.shared.permissions.set(kind, rule);
        self.problem = saved.err().map(|error| {
            format!("This applies until you close N4TSULINK, but was not saved. {error:#}")
        });
    }

    /// Takes the place of the pages while an app waits for an answer.
    fn question(&mut self, ui: &mut Ui, id: u64, kind: Kind, request: &str, behind: usize) {
        let since = match self.question {
            Some((shown, since)) if shown == id => since,
            _ => {
                let now = Instant::now();
                self.question = Some((id, now));
                now
            }
        };
        let title = match kind {
            Kind::Read => "An app wants to read this",
            Kind::Change => "An app wants to change this",
            Kind::Run => "An app wants to run this",
        };
        ui.label(strong(title, 21.0, INK));
        let more = match behind {
            0 => String::new(),
            1 => " One more request waits after this.".into(),
            count => format!(" {count} more requests wait after this."),
        };
        ui.label(text(
            format!("Nothing happens until you answer. No answer counts as no.{more}"),
            13.0,
            MUTED,
        ));
        ui.add_space(6.0);
        let area = ui.available_rect_before_wrap();
        let shown = area.with_max_y(area.bottom() - 54.0);
        ui.painter().rect_filled(shown, 22, WELL);
        ui.scope_builder(UiBuilder::new().max_rect(shown.shrink(16.0)), |ui| {
            let page = egui::ScrollArea::vertical()
                .id_salt(id)
                .auto_shrink(false)
                .show(ui, |ui| {
                    ui.set_max_width(ui.available_width() - 14.0);
                    ui.add(Label::new(text(request, 12.5, INK).monospace()).wrap());
                });
            let end = page.state.offset.y + page.inner_rect.height();
            if end + 1.0 < page.content_size.y {
                let place = Rect::from_center_size(shown.center_bottom(), vec2(214.0, 26.0));
                ui.painter().rect_filled(place, 13, MOON);
                let hint = "Scroll down to read all of it";
                theme::centered(ui.painter(), place.center(), hint, 12.0, BASE);
            }
        });
        // A click that was meant for something else must not answer a question that just appeared.
        let ready = since.elapsed() > Duration::from_millis(700);
        // The second one is for when the app gives up.
        let next = if ready { 1000 } else { 100 };
        ui.ctx().request_repaint_after(Duration::from_millis(next));
        ui.scope_builder(UiBuilder::new().max_rect(area), |ui| {
            at_bottom(ui, |ui| {
                if !ready {
                    ui.disable();
                }
                if theme::button(ui, "Allow once", true).clicked() {
                    self.shared.permissions.answer(id, true);
                }
                if theme::button(ui, "Refuse", false).clicked() {
                    self.shared.permissions.answer(id, false);
                }
                let always = match kind {
                    Kind::Read => "Always allow reading",
                    Kind::Change => "Always allow changes",
                    Kind::Run => "Always allow commands",
                };
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if theme::pill(ui, always, CARD, MUTED, vec2(0.0, 34.0)).clicked() {
                        self.set_rule(kind, Rule::Allow);
                        self.shared.permissions.answer(id, true);
                    }
                });
            });
        });
    }

    fn activity(&self, ui: &mut Ui) {
        ui.label(strong("What apps did here", 21.0, INK));
        let activity = self.shared.activity.lock().unwrap();
        if activity.is_empty() {
            ui.label(text(
                "Nothing yet. Every command and file an app uses is listed here until you close N4TSULINK.",
                13.0,
                MUTED,
            ));
            return;
        }
        ui.add_space(4.0);
        for entry in activity.iter() {
            Frame::new()
                .fill(BASE)
                .corner_radius(18)
                .inner_margin(Margin::symmetric(16, 11))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(strong(entry.tool.replace('_', " "), 13.0, INK));
                        if entry.refused {
                            ui.label(strong("Refused", 12.0, CORAL));
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let ago = format!("{} ago", duration(entry.at.elapsed()));
                            ui.label(text(ago, 12.0, MUTED));
                        });
                    });
                    if !entry.detail.is_empty() {
                        let detail = text(entry.detail.trim(), 12.0, MUTED).monospace();
                        ui.add(Label::new(detail).truncate());
                    }
                });
        }
    }
}

/// One choice out of a few, as a dark track with the current one raised.
fn choose<T: Copy + PartialEq>(ui: &mut Ui, choices: &[(T, &str)], current: T) -> Option<T> {
    let mut chosen = None;
    Frame::new()
        .fill(WELL)
        .corner_radius(22)
        .inner_margin(Margin::same(5))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                for &(choice, name) in choices {
                    let selected = choice == current;
                    let (fill, ink) = if selected {
                        (RAISED, INK)
                    } else {
                        (WELL, MUTED)
                    };
                    let response = theme::pill(ui, name, fill, ink, vec2(0.0, 34.0));
                    response.widget_info(|| {
                        let kind = egui::WidgetType::SelectableLabel;
                        egui::WidgetInfo::selected(kind, true, selected, name)
                    });
                    if response.clicked() {
                        chosen = Some(choice);
                    }
                }
            });
        });
    chosen
}

/// A row of buttons along the lower edge of the area.
fn at_bottom(ui: &mut Ui, row: impl FnOnce(&mut Ui)) {
    let area = ui.max_rect();
    let layout = Layout::left_to_right(Align::Center);
    let place = area.with_min_y(area.bottom() - 34.0);
    ui.scope_builder(UiBuilder::new().max_rect(place).layout(layout), row);
}

/// An app in the picker, with a dot under the chosen one.
fn capsule(ui: &mut Ui, guide: &Guide, chosen: bool) -> bool {
    let (rect, response) = ui.allocate_exact_size(vec2(76.0, 84.0), Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::RadioButton, true, chosen, guide.name)
    });
    let radius = CornerRadius::same(28);
    let fill = if chosen || response.hovered() {
        RAISED
    } else {
        BASE
    };
    let painter = ui.painter();
    painter.rect_filled(rect, radius, fill);
    theme::focus_ring(painter, rect, radius, &response);
    let badge = pos2(rect.center().x, rect.top() + 32.0);
    let (disc, ink) = if chosen { (MOON, CARD) } else { (WELL, MOON) };
    painter.circle_filled(badge, 19.0, disc);
    if chosen {
        painter.circle(rect.center_bottom(), 5.0, MOON, Stroke::new(3.0_f32, CARD));
    }
    theme::centered(painter, badge, guide.mark, 14.0, ink);
    theme::centered(painter, badge + vec2(0.0, 31.0), guide.name, 10.0, INK);
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

fn duration(time: Duration) -> String {
    match time.as_secs() {
        seconds @ ..60 => format!("{seconds} s"),
        seconds @ ..3600 => format!("{} min", seconds / 60),
        seconds => format!("{} h {} min", seconds / 3600, seconds / 60 % 60),
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        const BAR: f32 = 64.0;
        const EDGE: f32 = 28.0;
        let state = self.status.lock().unwrap().clone();
        let setup = self.setup.lock().unwrap().clone();
        let address = match &self.secret {
            Ok(secret) if setup.can_start() => Some(Address {
                host: setup.host.clone(),
                secret: secret.clone(),
            }),
            _ => None,
        };
        // Times on screen move on, and calls from apps arrive on another thread.
        ui.ctx().request_repaint_after(Duration::from_secs(1));

        let window = ui.max_rect();
        ui.painter().rect_filled(window, 0, BASE);
        theme::window_frame(ui, BAR);
        let title = Rect::from_min_size(window.min + vec2(EDGE, 0.0), vec2(300.0, BAR));
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(title)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| ui.label(strong(APP_NAME, 20.0, INK)),
        );

        let content = Rect::from_min_max(
            window.min + vec2(EDGE, BAR + 4.0),
            window.max - vec2(EDGE, EDGE),
        );
        let (left, right) = content.split_left_right_at_x(content.left() + 366.0);
        let (top, rest) = left.split_top_bottom_at_y(left.top() + 316.0);
        let (middle, bottom) = rest.split_top_bottom_at_y(rest.top() + 90.0);
        ui.scope_builder(UiBuilder::new().max_rect(top).id_salt("pass"), |ui| {
            self.pass(ui, &state, address.as_ref());
        });
        let middle = middle.shrink2(vec2(0.0, 14.0));
        ui.scope_builder(UiBuilder::new().max_rect(middle).id_salt("switch"), |ui| {
            self.switch(ui, &state, address.as_ref());
        });
        ui.scope_builder(UiBuilder::new().max_rect(bottom).id_salt("notice"), |ui| {
            self.notice(ui, &state, &setup);
        });

        let right = right.with_min_x(right.left() + 24.0);
        ui.painter().rect_filled(right, 32, CARD);
        let ready = !setup.checked || (setup.can_start() && setup.funnel);
        let tab = self
            .tab
            .unwrap_or(if ready { Tab::Apps } else { Tab::Setup });
        let inside = right.shrink2(vec2(24.0, 22.0));
        ui.scope_builder(UiBuilder::new().max_rect(inside).id_salt("right"), |ui| {
            if let Some((id, kind, request, behind)) = self.shared.permissions.next() {
                self.question(ui, id, kind, &request, behind);
                return;
            }
            let tabs = [
                (Tab::Setup, "Setup"),
                (Tab::Apps, "Connect an app"),
                (Tab::Permissions, "Permissions"),
                (Tab::Activity, "Activity"),
            ];
            if let Some(chosen) = choose(ui, &tabs, tab) {
                self.tab = Some(chosen);
            }
            ui.add_space(12.0);
            egui::ScrollArea::vertical()
                .id_salt((tab as u8, self.guide))
                .auto_shrink(false)
                .show(ui, |ui| {
                    // Leaves room for the scroll bar.
                    ui.set_max_width(ui.available_width() - 14.0);
                    match tab {
                        Tab::Setup => self.setup(ui, &setup),
                        Tab::Apps => self.apps(ui, address.as_ref()),
                        Tab::Permissions => self.permissions(ui),
                        Tab::Activity => self.activity(ui),
                    }
                });
        });
    }
}

impl Drop for App {
    /// Closing the window ends the tunnel and every command that an app started.
    fn drop(&mut self) {
        if let Some((stop, task)) = self.online.take() {
            stop.cancel();
            self.runtime.block_on(async {
                let _ = tokio::time::timeout(Duration::from_secs(5), task).await;
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_ends_with_funnel_and_checks_itself_off() {
        let steps = setup_steps(&Setup::default());
        assert!(steps.iter().all(|step| !step.done));
        assert_eq!(steps.last().unwrap().title, "Turn on Funnel");
        let done = Setup {
            checked: true,
            installed: true,
            signed_in: true,
            allowed: true,
            funnel: true,
            host: "pc.example.ts.net".into(),
        };
        assert!(setup_steps(&done).iter().all(|step| step.done));
    }

    #[test]
    fn durations_read_naturally() {
        let text = |seconds| duration(Duration::from_secs(seconds));
        assert_eq!(text(59), "59 s");
        assert_eq!(text(60), "1 min");
        assert_eq!(text(7500), "2 h 5 min");
    }
}
