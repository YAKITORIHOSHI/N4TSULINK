//! The window.

use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use anyhow::{Result, anyhow, bail, ensure};
use eframe::egui::{
    self, Align, CornerRadius, Frame, Id, Label, Layout, Margin, OpenUrl, Rect, Sense, Stroke, Ui,
    UiBuilder, pos2, vec2,
};
use tokio::{runtime::Runtime, task::JoinHandle};

use crate::{
    activity::Via,
    bridge::{Devices, Door, Reach},
    folders::{Folder, Found, MOST, describe, home, resolve},
    guides::{Guide, guides},
    installed,
    link::{Address, Setup, State},
    permissions::{Kind, Question, Rule},
    session::Session,
    startup,
    theme::{
        self, BASE, Brighten as _, CARD, CORAL, INK, MINT, MOON, MUTED, RAISED, WELL, strong, text,
    },
    tools::{computer_name, system_name},
    update,
};

const APP_NAME: &str = "N4TSULINK";
const HIDDEN: &str = "••••••••";

/// Shows the window until the user closes it. After an update by itself, it opens `quietly`, so
/// that it does not get in the way of what the user types.
pub fn open(session: &mut Session, quietly: bool) -> Result<()> {
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon/window.png"))?;
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(APP_NAME)
            .with_app_id("n4tsulink")
            .with_decorations(false)
            .with_inner_size([1000.0, 690.0])
            .with_min_inner_size([980.0, 600.0])
            // A window that opens like this stays hidden on Windows.
            .with_active(!quietly || cfg!(windows))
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
        Box::new(move |cc| Ok(Box::new(App::new(&cc.egui_ctx, session)))),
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
    Folders,
    Devices,
    Permissions,
    Activity,
}

/// Something that is looked up again every few seconds while the user watches it.
struct Lookout<T> {
    found: Arc<Mutex<Option<T>>>,
    /// When the last look began.
    look: Option<(Instant, JoinHandle<()>)>,
}

impl<T> Default for Lookout<T> {
    fn default() -> Self {
        Self {
            found: Arc::default(),
            look: None,
        }
    }
}

impl<T: Clone + Send + 'static> Lookout<T> {
    /// Returns what the last look found.
    fn watch<L>(
        &mut self,
        ctx: &egui::Context,
        runtime: &Runtime,
        look: impl FnOnce() -> L,
    ) -> Option<T>
    where
        L: Future<Output = T> + Send + 'static,
    {
        let recent = |(at, look): &(Instant, JoinHandle<()>)| {
            !look.is_finished() || at.elapsed() < Duration::from_secs(5)
        };
        if !self.look.as_ref().is_some_and(recent) {
            let (look, latest, ctx) = (look(), Arc::clone(&self.found), ctx.clone());
            let look = runtime.spawn(async move {
                let found = look.await;
                *latest.lock().unwrap() = Some(found);
                ctx.request_repaint();
            });
            self.look = Some((Instant::now(), look));
        }
        self.found.lock().unwrap().clone()
    }

    /// Makes the next look start at once.
    fn renew(&mut self) {
        self.look = None;
    }
}

struct App<'a> {
    session: &'a mut Session,
    devices: Lookout<Devices>,
    folders: Lookout<Vec<Found>>,
    /// Whether the system starts N4TSULINK at sign-in.
    startup: Lookout<bool>,
    /// Whether the Windows installer put this copy here.
    installed: bool,
    /// The folder that the user types.
    typed: String,
    /// The system's window for choosing a folder, while it is open.
    picker: Option<JoinHandle<Result<()>>>,
    system: String,
    /// Chosen by the user. Until then, setup shows itself while it is unfinished.
    tab: Option<Tab>,
    guide: usize,
    copied: Option<(Id, Instant)>,
    replacing: bool,
    /// The question on screen, and since when.
    question: Option<(u64, Instant)>,
    /// The page of Activity that the user went back to. Until then, it is the newest one.
    page: Option<usize>,
    last_tab: Option<Tab>,
    tab_slide: Option<(f32, f64)>,
    guide_slide: Option<(f32, f64)>,
    page_slide: Option<(f32, f64)>,
    problem: Option<String>,
}

impl<'a> App<'a> {
    fn new(ctx: &egui::Context, session: &'a mut Session) -> Self {
        theme::install(ctx);
        session.window_opened(ctx);
        session.touched = Instant::now();
        Self {
            session,
            devices: Lookout::default(),
            folders: Lookout::default(),
            startup: Lookout::default(),
            installed: installed::is_installed(),
            typed: String::new(),
            picker: None,
            system: system_name(),
            tab: None,
            guide: 0,
            copied: None,
            replacing: false,
            question: None,
            page: None,
            last_tab: None,
            tab_slide: None,
            guide_slide: None,
            page_slide: None,
            problem: None,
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
            let message = match &self.session.secret {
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
                    self.session.replace_link();
                    self.replacing = false;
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
        let busy = matches!(state, State::Starting(_) | State::NeedsApproval(_))
            || self.session.is_returning();
        let online = matches!(state, State::Online(_));
        let slide = ui.ctx().animate_bool_with_time_and_easing(
            ui.id().with("slide"),
            online,
            0.28,
            egui::emath::easing::cubic_out,
        );
        let time = ui.input(|input| input.time) as f32;
        for index in 0..6_u8 {
            let along = f32::from(index);
            if slide < 0.99 {
                let glow = if busy {
                    0.25 + 0.75 * (0.5 + 0.5 * (along * 0.9 - time * 5.0).cos())
                } else {
                    0.15 + along * 0.15
                };
                let center = pos2(track.right() - 106.0 + along * 14.0, track.center().y);
                theme::chevron(
                    ui.painter(),
                    center,
                    11.0,
                    MOON.gamma_multiply(glow * (1.0 - slide)),
                    1.0,
                );
            }
            if slide > 0.01 {
                let glow = 0.15 + (5.0 - along) * 0.08;
                let center = pos2(track.left() + 36.0 + along * 14.0, track.center().y);
                theme::chevron(
                    ui.painter(),
                    center,
                    11.0,
                    MOON.gamma_multiply(glow * slide),
                    -1.0,
                );
            }
        }
        if busy {
            ui.ctx().request_repaint_after(Duration::from_millis(33));
        }
        let label = match (online, busy) {
            (true, _) => "Go offline",
            (_, true) => "Cancel",
            _ => "Go online",
        };
        let x = egui::lerp((track.left() + 8.0)..=(track.right() - 178.0), slide);
        let place = Rect::from_min_size(pos2(x, track.top() + 8.0), vec2(170.0, 46.0));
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
                    Some(address) if !(online || busy) => self.session.go_online(address.clone()),
                    _ => self.session.go_offline(),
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
            State::Offline if matches!(self.session.shared.bridge.door(), Door::Open) => (
                MUTED,
                "Only your devices can reach this computer",
                "Go online when you want an app to use this computer's own link.".into(),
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
                if self.session.shared.bridge.is_on() {
                    "Apps with your link can use your devices"
                } else {
                    "Apps with your link can use this computer"
                },
                if self.session.stays_in_tray() {
                    "They can do what you chose under Permissions. The link stays online when you close this window. The tray icon shows it."
                } else {
                    "They can do what you chose under Permissions. Closing this window also takes you offline."
                }
                .into(),
            ),
            State::Failed(error) if self.session.is_returning() => {
                (CORAL, "Trying again in a moment", error.clone())
            }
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
                        theme::smooth_scroll(
                            ui,
                            "notice_scroll",
                            Some((ui.available_height() - 50.0).max(40.0)),
                            true,
                            |ui| ui.label(text(detail, 12.5, MUTED)),
                        );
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
        if !(setup.installed && setup.signed_in && setup.funnel) {
            ui.label(text(
                "The first two steps are enough if your apps use the link of another device of yours. See Devices.",
                13.0,
                MUTED,
            ));
        }
    }

    fn tray(&mut self, ui: &mut Ui) {
        let keep = self.session.keep_in_tray();
        ui.add_space(6.0);
        card(ui, |ui| {
            if let Some(keep) = on_or_off(ui, "Stay in the tray", keep) {
                self.problem = self.session.set_keep_in_tray(keep).err().map(not_saved);
            }
            ui.label(text(
                "Closing the window keeps your link, the bridge and running commands going. Quit from the icon in the system tray to end them.",
                12.5,
                MUTED,
            ));
            if keep && !self.session.has_tray() {
                ui.label(text(
                    "This desktop shows no tray icons, so closing the window still quits.",
                    12.5,
                    CORAL,
                ));
            }
        });
    }

    fn startup(&mut self, ui: &mut Ui) {
        let look = || async { startup::is_on() };
        let runtime = &self.session.runtime;
        let on = self.startup.watch(ui.ctx(), runtime, look);
        ui.add_space(6.0);
        card(ui, |ui| {
            if let Some(on) = on_or_off(ui, "Start when you sign in", on.unwrap_or_default()) {
                self.problem = startup::switch(on).err().map(|error| format!("{error:#}."));
                self.startup.renew();
            }
            let how = if self.session.has_tray() || !self.session.keep_in_tray() {
                "N4TSULINK opens in the system tray, without its window."
            } else {
                "N4TSULINK opens with its window, because it has no icon in the tray."
            };
            ui.label(text(
                format!("{how} Your link comes back by itself if you were online before."),
                12.5,
                MUTED,
            ));
        });
    }

    fn updates(&mut self, ui: &mut Ui, state: &State) {
        use update::State::*;

        let updates = Arc::clone(&self.session.updates);
        let found = updates.state();
        let version = update::VERSION;
        let (color, status) = match &found {
            Idle => (MUTED, format!("This is version {version}.")),
            Checking => (
                MUTED,
                format!("This is version {version}. Looking for a newer one ..."),
            ),
            Newest => (MINT, format!("This is version {version}, the newest one.")),
            Downloading(version, percent) => {
                (MOON, format!("Getting version {version}: {percent}%"))
            }
            Installed(version) => (
                MINT,
                format!(
                    "Version {version} is installed. It runs the next time that N4TSULINK opens."
                ),
            ),
            NeedsPassword(version) => (
                MOON,
                format!(
                    "Version {version} is there. Linux asks for your password to install it, because this copy belongs to the system."
                ),
            ),
            ByHand(version, reason) => (
                CORAL,
                format!("Version {version} is there, but this copy cannot update itself. {reason}"),
            ),
            Failed(error) => (CORAL, format!("Could not update. {error}")),
        };
        ui.add_space(6.0);
        card(ui, |ui| {
            if let Some(on) = on_or_off(ui, "Automatic updates", updates.is_automatic()) {
                self.problem = updates.switch(on).err().map(not_saved);
            }
            ui.label(text(
                "New versions come from N4TSULINK's own page on GitHub. N4TSULINK checks the file, and never restarts while an app uses this computer.",
                12.5,
                MUTED,
            ));
            ui.label(text(status, 12.5, color));
            if let Some(problem) = &self.problem {
                ui.label(text(problem, 12.5, CORAL));
            }
            let busy = self.session.shared.idle().is_none();
            ui.horizontal(|ui| match &found {
                Checking | Downloading(..) => {}
                Installed(_) => {
                    let online = matches!(state, State::Online(_));
                    ui.add_enabled_ui(!busy, |ui| {
                        if theme::button(ui, "Restart now", true).clicked() {
                            self.session.restart(Some("window"));
                        }
                    });
                    let about = match (busy, online) {
                        (true, _) => "An app is using this computer.",
                        (_, true) => "Your link is back after a few seconds.",
                        _ => "",
                    };
                    ui.label(text(about, 12.5, MUTED));
                }
                NeedsPassword(_) => {
                    if theme::button(ui, "Install update", true).clicked() {
                        let updates = Arc::clone(&updates);
                        self.session
                            .runtime
                            .spawn(async move { updates.install_with_password().await });
                    }
                }
                ByHand(..) => {
                    if theme::button(ui, "Open download page", true).clicked() {
                        ui.ctx().open_url(OpenUrl::new_tab(update::RELEASES_PAGE));
                    }
                }
                Idle | Newest | Failed(_) => {
                    if theme::button(ui, "Check now", false).clicked() {
                        updates.check_now();
                    }
                }
            });
        });
        if !self.installed {
            ui.add_space(6.0);
            card(ui, |ui| {
                ui.label(strong("N4TSULINK is not installed", 14.5, INK));
                ui.label(text(
                    format!(
                        "It runs from this file, and is gone when you delete it: {}. The setup file installs it, and your link, permissions and folders stay as they are.",
                        update::executable().display()
                    ),
                    12.5,
                    MUTED,
                ));
                if theme::button(ui, "Get the setup file", false).clicked() {
                    ui.ctx().open_url(OpenUrl::new_tab(update::RELEASES_PAGE));
                }
            });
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
        let executable = update::executable();
        let guides = guides(address.unwrap_or(&example), &executable.to_string_lossy());
        ui.label(strong("Which app do you want to connect?", 21.0, INK));
        ui.label(text(
            "One link is enough. Through it, the app also reaches your other devices.",
            13.0,
            MUTED,
        ));
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(7.0, 14.0);
            for (index, guide) in guides.iter().enumerate() {
                if capsule(ui, guide, index == self.guide) && index != self.guide {
                    let dir = if index > self.guide { 1.0 } else { -1.0 };
                    self.guide_slide = Some((dir, ui.input(|input| input.time)));
                    self.guide = index;
                }
            }
        });
        ui.add_space(12.0);
        let dx = slide_offset(ui.ctx(), &mut self.guide_slide, 32.0, 0.18);
        slide_horizontally(ui, dx, |ui| self.guide(ui, &guides[self.guide], address));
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

    fn folders(&mut self, ui: &mut Ui) {
        ui.label(strong("Where should apps work?", 21.0, INK));
        ui.label(text(
            "Apps work in the folders that are on, and pick by what you ask. Commands start in your home folder. If an app needs something outside, it is told to ask you first. Nothing is locked: what apps can open is up to Permissions.",
            13.0,
            MUTED,
        ));
        ui.add_space(6.0);
        let shared = Arc::clone(&self.session.shared);
        let looking = Arc::clone(&shared);
        let look = || async move { looking.folders.found_all().await };
        let found = self.folders.watch(ui.ctx(), &self.session.runtime, look);
        let list = shared.folders.list();
        let mut changed = None;
        if list.is_empty() {
            card(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(strong(home().display().to_string(), 14.5, INK));
                });
                ui.label(text(
                    "Your home folder. Apps work here until you add a project folder.",
                    12.5,
                    MUTED,
                ));
            });
        }
        // Two beside each other in a large window.
        let columns = if ui.available_width() < 900.0 { 1 } else { 2 };
        for row in list.chunks(columns) {
            ui.columns(columns, |columns| {
                for (folder, ui) in row.iter().zip(columns) {
                    let there = found
                        .iter()
                        .flatten()
                        .all(|(known, there)| *there || Path::new(known) != folder.path);
                    match project(ui, folder, there) {
                        Some(Choice::Switch(on)) => {
                            changed = Some(shared.folders.switch(&folder.path, on));
                        }
                        Some(Choice::Remove) => {
                            changed = Some(shared.folders.remove(&folder.path));
                        }
                        None => {}
                    }
                }
            });
        }
        if !list.is_empty() && list.iter().all(|folder| !folder.on) {
            let none = "None is on, so apps work in your home folder.";
            ui.label(text(none, 13.0, MUTED));
        }
        ui.add_space(6.0);
        if list.len() < MOST {
            ui.horizontal(|ui| {
                let buttons =
                    theme::button_width(ui, "Add") + theme::button_width(ui, "Browse") + 16.0;
                let width = ui.available_width() - buttons;
                let field = Frame::new()
                    .fill(WELL)
                    .corner_radius(17)
                    .inner_margin(Margin::symmetric(14, 8))
                    .show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.typed)
                                .hint_text("Type or paste a folder")
                                .frame(Frame::NONE)
                                .desired_width(width - 28.0),
                        )
                    })
                    .inner;
                let entered = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if theme::button(ui, "Add", true).clicked() || entered {
                    changed = Some(self.add_typed_folder());
                }
                if theme::button(ui, "Browse", false).clicked() && self.picker.is_none() {
                    let shared = Arc::clone(&shared);
                    let ctx = ui.ctx().clone();
                    self.picker = Some(self.session.runtime.spawn(async move {
                        let asked = Instant::now();
                        let dialog = rfd::AsyncFileDialog::new().set_title("Choose a project folder");
                        let chosen = dialog.pick_folder().await;
                        ctx.request_repaint();
                        match chosen {
                            Some(folder) => shared.folders.add(folder.path().into()),
                            // Nobody can close a window this fast, so there was none.
                            None if asked.elapsed() < Duration::from_millis(400) => bail!(
                                "This system has no window for choosing a folder. Type or paste the folder instead."
                            ),
                            None => Ok(()),
                        }
                    }));
                }
            });
        } else {
            let full = format!("The list is full. It holds {MOST} folders.");
            ui.label(text(full, 13.0, MUTED));
        }
        if self.picker.as_ref().is_some_and(JoinHandle::is_finished)
            && let Some(picker) = self.picker.take()
        {
            changed = self.session.runtime.block_on(picker).ok();
        }
        if let Some(changed) = changed {
            self.problem = changed.err().map(|error| format!("{error:#}"));
            self.folders.renew();
        }
        if let Some(problem) = &self.problem {
            ui.label(text(problem, 13.0, CORAL));
        }
    }

    fn add_typed_folder(&mut self) -> Result<()> {
        let typed = self.typed.trim();
        if typed.is_empty() {
            return Ok(());
        }
        let folder = resolve(typed);
        ensure!(folder.is_dir(), "{} is not a folder here", folder.display());
        self.session.shared.folders.add(folder)?;
        self.typed.clear();
        Ok(())
    }

    fn devices(&mut self, ui: &mut Ui) {
        ui.label(strong("Your devices", 21.0, INK));
        ui.label(text(
            "One link is enough. An app that has the link of one device can use all of them. Each device follows its own permissions, and asks you in its own window.",
            13.0,
            MUTED,
        ));
        ui.add_space(6.0);
        let on = self.session.shared.bridge.is_on();
        card(ui, |ui| {
            if let Some(on) = on_or_off(ui, "Bridge", on) {
                self.problem = self.session.shared.bridge.switch(on).err().map(not_saved);
            }
            ui.label(text(
                "On lets your other computers on this Tailscale account use this one, and lets this computer's link reach them.",
                12.5,
                MUTED,
            ));
            if let (true, Door::Stuck(reason)) = (on, self.session.shared.bridge.door()) {
                ui.label(text(reason, 12.5, CORAL));
            }
        });
        if let Some(problem) = &self.problem {
            ui.label(text(problem, 13.0, CORAL));
        }
        if !on {
            return;
        }
        let bridge = Arc::clone(&self.session.shared.bridge);
        let look = || async move { bridge.survey().await };
        let found = self.devices.watch(ui.ctx(), &self.session.runtime, look);
        let Some(Ok((name, devices))) = found else {
            if found.is_none() {
                ui.label(text("Looking for your devices ...", 13.0, MUTED));
            }
            return;
        };
        device(ui, &name, MINT, "This computer", &self.system);
        for (other, reach) in &devices {
            let (color, state, detail) = match reach {
                Reach::Ready(hello) => (
                    MINT,
                    "Ready",
                    &*format!(
                        "{}, N4TSULINK {}\nWorks in {}",
                        hello.system,
                        hello.version,
                        describe(&hello.folders)
                    ),
                ),
                Reach::Closed => (
                    CORAL,
                    "Not answering",
                    "Wake it up, open N4TSULINK on it and keep it running. It needs version 0.2.0 or newer, with the bridge on.",
                ),
                Reach::Offline => (
                    MUTED,
                    "Offline",
                    "Turn it on, and check that Tailscale is connected there.",
                ),
                Reach::Refused(reason) => (CORAL, "Not ready", reason.as_str()),
            };
            device(ui, &other.name, color, state, detail);
        }
        ui.add_space(6.0);
        ui.label(strong("Add a device", 15.0, INK));
        for (index, step) in [
            "Install Tailscale on it, and sign in with the same account as here.",
            "Open N4TSULINK on it and keep it running. It does not have to go online.",
        ]
        .iter()
        .enumerate()
        {
            ui.horizontal_top(|ui| {
                theme::marker(ui, index + 1, false);
                ui.vertical(|ui| {
                    ui.add_space(5.0);
                    ui.label(text(*step, 13.0, MUTED));
                });
            });
        }
    }

    fn permissions(&mut self, ui: &mut Ui) {
        ui.label(strong("What may apps do?", 21.0, INK));
        ui.label(text(
            "You decide, whatever the app says. Ask shows you each request here and waits for your answer. This also holds for apps that come through your other devices.",
            13.0,
            MUTED,
        ));
        ui.add_space(6.0);
        let rules = self.session.shared.permissions.rules();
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
            card(ui, |ui| {
                let choices = [
                    (Rule::Allow, "Allow"),
                    (Rule::Ask, "Ask"),
                    (Rule::Block, "Block"),
                ];
                ui.horizontal(|ui| {
                    ui.set_min_height(44.0);
                    ui.label(strong(kind.name(), 15.0, INK));
                    // The width of the three choices.
                    ui.add_space(ui.available_width() - 199.0);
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
        let saved = self.session.shared.permissions.set(kind, rule);
        self.problem = saved.err().map(not_saved);
    }

    /// Takes the place of the pages while an app waits for an answer.
    fn question(&mut self, ui: &mut Ui, question: &Question, behind: usize) {
        let (id, kind) = (question.id, question.kind);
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
        let through = match &question.from {
            Some(from) => format!("It comes through your device {}. ", from.device),
            None => String::new(),
        };
        ui.label(text(
            format!("{through}Nothing happens until you answer. No answer counts as no.{more}"),
            13.0,
            MUTED,
        ));
        ui.add_space(6.0);
        let area = ui.available_rect_before_wrap();
        let shown = area.with_max_y(area.bottom() - 54.0);
        ui.painter().rect_filled(shown, 22, WELL);
        ui.scope_builder(UiBuilder::new().max_rect(shown.shrink(16.0)), |ui| {
            let page = theme::smooth_scroll(ui, id, None, false, |ui| {
                ui.set_max_width(ui.available_width() - 14.0);
                ui.add(Label::new(text(&question.text, 12.5, INK).monospace()).wrap());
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
                    self.session.shared.permissions.answer(id, true);
                }
                if theme::button(ui, "Refuse", false).clicked() {
                    self.session.shared.permissions.answer(id, false);
                }
                let always = match kind {
                    Kind::Read => "Always allow reading",
                    Kind::Change => "Always allow changes",
                    Kind::Run => "Always allow commands",
                };
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if theme::pill(ui, always, CARD, MUTED, vec2(0.0, 34.0)).clicked() {
                        self.set_rule(kind, Rule::Allow);
                        self.session.shared.permissions.answer(id, true);
                    }
                });
            });
        });
    }

    fn activity(&mut self, ui: &mut Ui) {
        let shared = Arc::clone(&self.session.shared);
        let activity = shared.activity.lock().unwrap();
        let pages = activity.pages();
        let newest = pages.end.saturating_sub(1);
        let page = self.page.unwrap_or(newest).clamp(pages.start, newest);
        let mut turned = None;
        // The newest page is the first one.
        let place = (pages.end - page, pages.len());
        ui.horizontal(|ui| {
            ui.set_min_height(34.0);
            ui.label(strong("What apps did here", 21.0, INK));
            turned = turn(ui, place);
        });
        if pages.is_empty() {
            ui.label(text(
                "Nothing yet. Every command and file an app uses is listed here until you quit N4TSULINK.",
                13.0,
                MUTED,
            ));
            return;
        }
        ui.add_space(4.0);
        let dx = slide_offset(ui.ctx(), &mut self.page_slide, 32.0, 0.18);
        slide_horizontally(ui, dx, |ui| {
            for entry in activity.page(page) {
                Frame::new()
                    .fill(BASE)
                    .corner_radius(18)
                    .inner_margin(Margin::symmetric(16, 11))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.label(strong(entry.tool.replace('_', " "), 13.0, INK));
                            let via = match &entry.via {
                                Some(Via::From(device)) => format!("from {device}"),
                                Some(Via::On(device)) => format!("on {device}"),
                                None => String::new(),
                            };
                            ui.label(text(via, 12.0, MUTED));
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
        });
        ui.horizontal(|ui| turned = turned.or(turn(ui, place)));
        if let Some(older) = turned {
            let dir = if older { 1.0 } else { -1.0 };
            self.page_slide = Some((dir, ui.input(|input| input.time)));
            let page = if older { page - 1 } else { page + 1 };
            self.page = (page < newest).then_some(page);
        }
    }
}

/// The buttons to the other pages, if there are any. Returns whether an older one is wanted.
fn turn(ui: &mut Ui, (page, pages): (usize, usize)) -> Option<bool> {
    let mut wanted = None;
    if pages > 1 {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            for (older, label, there) in [(true, "Older", page < pages), (false, "Newer", page > 1)]
            {
                ui.add_enabled_ui(there, |ui| {
                    if theme::button(ui, label, false).clicked() {
                        wanted = Some(older);
                    }
                });
                if older {
                    ui.label(text(format!("Page {page} of {pages}"), 12.5, MUTED));
                }
            }
        });
    }
    wanted
}

fn not_saved(error: anyhow::Error) -> String {
    format!("This applies until you quit N4TSULINK, but was not saved. {error:#}")
}

fn card(ui: &mut Ui, content: impl FnOnce(&mut Ui)) {
    Frame::new()
        .fill(BASE)
        .corner_radius(24)
        .inner_margin(Margin::same(18))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            content(ui);
        });
}

/// The first line of a card: a dot and a name, and its state on the right.
fn titled(ui: &mut Ui, name: &str, color: egui::Color32, state: &str) {
    ui.horizontal(|ui| {
        let (dot, _) = ui.allocate_exact_size(vec2(10.0, 18.0), Sense::hover());
        ui.painter().circle_filled(dot.center(), 4.5, color);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(strong(state, 12.5, color));
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.add(Label::new(strong(name, 14.5, INK)).truncate())
                    .on_hover_text(name);
            });
        });
    });
}

enum Choice {
    Switch(bool),
    Remove,
}

/// A project folder with its switch.
fn project(ui: &mut Ui, folder: &Folder, there: bool) -> Option<Choice> {
    let whole = folder.path.display().to_string();
    let name = folder.path.file_name().unwrap_or(folder.path.as_os_str());
    let name = name.to_string_lossy();
    let (color, place) = if there {
        (MUTED, whole.clone())
    } else {
        (CORAL, format!("Not there now: {whole}"))
    };
    let mut choice = None;
    ui.push_id(&folder.path, |ui| {
        card(ui, |ui| {
            ui.horizontal_top(|ui| {
                // The width of the switch and the button.
                let room = vec2(ui.available_width() - 207.0, 44.0);
                ui.allocate_ui_with_layout(room, Layout::top_down(Align::Min), |ui| {
                    ui.set_width(room.x);
                    ui.spacing_mut().item_spacing.y = 3.0;
                    ui.add_space(4.0);
                    let ink = if folder.on { INK } else { MUTED };
                    for line in [strong(name, 14.5, ink), text(place, 12.5, color)] {
                        ui.add(Label::new(line).truncate()).on_hover_text(&whole);
                    }
                });
                if let Some(on) = choose(ui, &[(true, "On"), (false, "Off")], folder.on) {
                    choice = Some(Choice::Switch(on));
                }
                let middle = Layout::left_to_right(Align::Center);
                ui.allocate_ui_with_layout(vec2(88.0, 44.0), middle, |ui| {
                    if theme::button(ui, "Remove", false).clicked() {
                        choice = Some(Choice::Remove);
                    }
                });
            });
        });
    });
    choice
}

fn device(ui: &mut Ui, name: &str, color: egui::Color32, state: &str, detail: &str) {
    card(ui, |ui| {
        titled(ui, name, color, state);
        ui.label(text(detail, 12.5, MUTED));
    });
}

/// The first line of a card with a switch.
fn on_or_off(ui: &mut Ui, name: &str, on: bool) -> Option<bool> {
    let row = ui.push_id(name, |ui| {
        ui.horizontal_top(|ui| {
            // The width and the height of the two choices.
            let (room, middle) = (
                vec2(ui.available_width() - 111.0, 44.0),
                Layout::left_to_right(Align::Center),
            );
            ui.allocate_ui_with_layout(room, middle, |ui| {
                ui.set_width(room.x);
                ui.label(strong(name, 15.0, INK));
            });
            choose(ui, &[(true, "On"), (false, "Off")], on)
        })
    });
    row.inner.inner
}

#[derive(Clone, Copy)]
struct ChooseSlide {
    x: f32,
    width: f32,
}

/// One choice out of a few, as a dark track with the current one sliding smoothly.
fn choose<T: Copy + PartialEq>(ui: &mut Ui, choices: &[(T, &str)], current: T) -> Option<T> {
    let mut chosen = None;
    let slide_id = ui.id().with("choose_slide");
    Frame::new()
        .fill(WELL)
        .corner_radius(22)
        .inner_margin(Margin::same(5))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                let enabled = ui.is_enabled();
                let mut items = Vec::with_capacity(choices.len());
                for &(choice, name) in choices {
                    let (galley, size) = theme::pill_layout(ui, name, vec2(0.0, 34.0), 25.0);
                    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
                    let selected = choice == current;
                    response.widget_info(|| {
                        let kind = egui::WidgetType::SelectableLabel;
                        egui::WidgetInfo::selected(kind, true, selected, name)
                    });
                    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
                    if response.clicked() {
                        chosen = Some(choice);
                    }
                    items.push((rect, response, galley, selected));
                }

                let Some(track_left) = items.first().map(|item| item.0.min.x) else {
                    return;
                };
                let selected_rect = items
                    .iter()
                    .find(|item| item.3)
                    .map_or(items[0].0, |item| item.0);
                let target_x = selected_rect.min.x - track_left;
                let target_w = selected_rect.width();
                let mut slide = ui
                    .ctx()
                    .data_mut(|data| data.get_temp::<ChooseSlide>(slide_id))
                    .unwrap_or(ChooseSlide {
                        x: target_x,
                        width: target_w,
                    });
                theme::slide_towards(ui.ctx(), &mut slide.x, target_x, 18.0);
                theme::slide_towards(ui.ctx(), &mut slide.width, target_w, 18.0);
                ui.ctx().data_mut(|data| data.insert_temp(slide_id, slide));

                let pill_rect = Rect::from_min_size(
                    pos2(track_left + slide.x, selected_rect.min.y),
                    vec2(slide.width, selected_rect.height()),
                );
                let ctx = ui.ctx().clone();
                let painter = ui.painter();

                for (rect, response, _, selected) in &items {
                    if *selected {
                        continue;
                    }
                    let hover = ctx.animate_bool_with_time_and_easing(
                        response.id.with("hover"),
                        response.hovered() && enabled,
                        0.14,
                        egui::emath::easing::cubic_out,
                    );
                    if hover > 0.01 {
                        let radius = CornerRadius::same((rect.height() / 2.0).min(17.0) as u8);
                        painter.rect_filled(*rect, radius, theme::mix(WELL, RAISED, 0.35 * hover));
                    }
                }

                let active_response = items.iter().find(|item| item.3).map(|item| &item.1);
                let active_hover = ctx.animate_bool_with_time_and_easing(
                    slide_id.with("hover"),
                    active_response.is_some_and(|r| r.hovered()) && enabled,
                    0.14,
                    egui::emath::easing::cubic_out,
                );
                let active_press = ctx.animate_bool_with_time_and_easing(
                    slide_id.with("press"),
                    active_response.is_some_and(|r| r.is_pointer_button_down_on()) && enabled,
                    0.08,
                    egui::emath::easing::cubic_out,
                );
                let lift = 1.0 + 0.12 * active_hover - 0.26 * active_press;
                let pill_radius = CornerRadius::same((pill_rect.height() / 2.0).min(17.0) as u8);
                painter.rect_filled(pill_rect, pill_radius, RAISED.gamma_multiply_rgb(lift));

                for (rect, response, galley, _) in items {
                    let radius = CornerRadius::same((rect.height() / 2.0).min(17.0) as u8);
                    theme::focus_ring(painter, rect, radius, &response);
                    let overlap = (pill_rect.right().min(rect.right())
                        - pill_rect.left().max(rect.left()))
                    .max(0.0)
                        / rect.width().max(1.0);
                    let hover = ctx.animate_bool_with_time_and_easing(
                        response.id.with("hover"),
                        response.hovered() && enabled,
                        0.14,
                        egui::emath::easing::cubic_out,
                    );
                    let base_ink = theme::mix(MUTED, INK, 0.45 * hover);
                    let ink = theme::mix(base_ink, INK, overlap);
                    painter.galley(rect.center() - galley.size() / 2.0, galley, ink);
                }
            });
        });
    chosen
}

fn slide_offset(
    ctx: &egui::Context,
    anim: &mut Option<(f32, f64)>,
    distance: f32,
    duration: f64,
) -> f32 {
    let Some((dir, started)) = *anim else {
        return 0.0;
    };
    let now = ctx.input(|input| input.time);
    let progress = ((now - started) / duration).clamp(0.0, 1.0) as f32;
    if progress >= 1.0 {
        *anim = None;
        return 0.0;
    }
    ctx.request_repaint();
    let eased = 1.0 - (1.0 - progress).powi(3);
    dir * distance * (1.0 - eased)
}

fn slide_horizontally(ui: &mut Ui, dx: f32, content: impl FnOnce(&mut Ui)) {
    if dx == 0.0 {
        content(ui);
        return;
    }
    let area = ui.available_rect_before_wrap();
    let mut clip = ui.clip_rect();
    clip.min.x = clip.min.x.max(area.left());
    clip.max.x = clip.max.x.min(area.right());
    let shifted = Rect::from_min_max(
        pos2(area.left() + dx, area.top()),
        pos2(area.right() + dx, f32::INFINITY),
    );
    ui.scope_builder(UiBuilder::new().max_rect(shifted), |ui| {
        ui.set_clip_rect(clip);
        content(ui);
    });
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
    let ctx = ui.ctx();
    let chosen_t = ctx.animate_bool_with_time_and_easing(
        response.id.with("chosen"),
        chosen,
        0.18,
        egui::emath::easing::cubic_out,
    );
    let hover_t = ctx.animate_bool_with_time_and_easing(
        response.id.with("hover"),
        response.hovered(),
        0.14,
        egui::emath::easing::cubic_out,
    );
    let visual = rect.translate(vec2(0.0, -2.0 * hover_t.max(chosen_t)));
    let radius = CornerRadius::same(28);
    let fill = theme::mix(BASE, RAISED, chosen_t.max(hover_t));
    let painter = ui.painter();
    painter.rect_filled(visual, radius, fill);
    theme::focus_ring(painter, visual, radius, &response);
    let badge = pos2(visual.center().x, visual.top() + 32.0);
    let disc = theme::mix(WELL, MOON, chosen_t);
    let ink = theme::mix(MOON, CARD, chosen_t);
    painter.circle_filled(badge, 19.0, disc);
    if chosen_t > 0.01 {
        let dot = visual.center_bottom() + vec2(0.0, 5.0 * (1.0 - chosen_t));
        painter.circle(dot, 5.0 * chosen_t, MOON, Stroke::new(3.0_f32, CARD));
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

impl eframe::App for App<'_> {
    /// Also runs while the window is hidden or minimized.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        use egui::ViewportCommand;

        let (used, minimized) = ctx.input(|input| {
            let minimized = input.viewport().minimized == Some(true);
            (!input.events.is_empty(), minimized)
        });
        if used {
            self.session.touched = Instant::now();
        }
        // Windows does not show a new window that starts minimized.
        let how = if minimized && self.session.stays_in_tray() {
            "tray"
        } else {
            "quiet"
        };
        if self.session.attend(Some(how)) {
            ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(ViewportCommand::Focus);
        }
        if self.session.is_ending() {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        const BAR: f32 = 64.0;
        const EDGE: f32 = 28.0;
        let state = self.session.state();
        let setup = self.session.setup.lock().unwrap().clone();
        let address = self.session.address();
        // Times on screen move on, and calls from apps arrive on another thread.
        ui.ctx().request_repaint_after(Duration::from_secs(1));

        let window = ui.max_rect();
        ui.painter().rect_filled(window, 0, BASE);
        theme::window_frame(ui, BAR);
        let title = Rect::from_min_size(window.min + vec2(EDGE, 0.0), vec2(400.0, BAR));
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(title)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.label(strong(APP_NAME, 20.0, INK));
                use update::State::{ByHand, Installed, NeedsPassword};
                let found = self.session.updates.state();
                if matches!(found, Installed(_) | NeedsPassword(_) | ByHand(..)) {
                    ui.add_space(8.0);
                    if theme::button(ui, "Update ready", false).clicked() {
                        self.tab = Some(Tab::Setup);
                    }
                }
            },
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
            if let Some((question, behind)) = self.session.shared.permissions.next() {
                self.question(ui, &question, behind);
                return;
            }
            let tabs = [
                (Tab::Setup, "Setup"),
                (Tab::Apps, "Apps"),
                (Tab::Folders, "Folders"),
                (Tab::Devices, "Devices"),
                (Tab::Permissions, "Permissions"),
                (Tab::Activity, "Activity"),
            ];
            let tab = if let Some(chosen) = choose(ui, &tabs, tab) {
                self.tab = Some(chosen);
                chosen
            } else {
                tab
            };
            if let Some(previous) = self.last_tab
                && previous != tab
            {
                let dir = if (tab as usize) > (previous as usize) {
                    1.0
                } else {
                    -1.0
                };
                self.tab_slide = Some((dir, ui.input(|input| input.time)));
            }
            self.last_tab = Some(tab);
            ui.add_space(12.0);
            let area = ui.available_rect_before_wrap();
            let dx = slide_offset(ui.ctx(), &mut self.tab_slide, 48.0, 0.22);
            ui.scope_builder(
                UiBuilder::new().max_rect(area.translate(vec2(dx, 0.0))),
                |ui| {
                    ui.set_clip_rect(ui.clip_rect().intersect(area));
                    theme::smooth_scroll(
                        ui,
                        (tab as u8, self.guide, self.page),
                        None,
                        false,
                        |ui| {
                            // Leaves room for the scroll bar.
                            ui.set_max_width(ui.available_width() - 14.0);
                            match tab {
                                Tab::Setup => {
                                    self.setup(ui, &setup);
                                    self.tray(ui);
                                    self.startup(ui);
                                    self.updates(ui, &state);
                                }
                                Tab::Apps => self.apps(ui, address.as_ref()),
                                Tab::Folders => self.folders(ui),
                                Tab::Devices => self.devices(ui),
                                Tab::Permissions => self.permissions(ui),
                                Tab::Activity => self.activity(ui),
                            }
                        },
                    );
                },
            );
        });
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

    #[test]
    fn slide_offset_eases_and_clears() {
        let ctx = egui::Context::default();
        let mut anim = Some((1.0, -0.5));
        assert_eq!(slide_offset(&ctx, &mut anim, 48.0, 0.2), 0.0);
        assert!(anim.is_none());
    }
}
