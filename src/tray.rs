//! The icon in the system tray, which stays when the window is closed.

use std::sync::Arc;

use tokio::runtime::Handle;

use crate::session::{Caller, Event, Look};

const TITLE: &str = "N4TSULINK";

/// The app's icon with a dot for the state of the link, as red, green, blue and opacity.
fn picture(size: u32, online: bool) -> Vec<u8> {
    let file: &[u8] = match size {
        24 => include_bytes!("../assets/icon/24.png"),
        32 => include_bytes!("../assets/icon/32.png"),
        _ => include_bytes!("../assets/icon/48.png"),
    };
    let icon = eframe::icon_data::from_png_bytes(file).expect("the icon is a PNG");
    let mut pixels = icon.rgba;
    let size = size as f32;
    let (radius, edge) = (size * 0.2, size * 0.07);
    let center = size - radius - edge;
    let color = if online {
        [140, 232, 194]
    } else {
        [166, 183, 226]
    };
    for (index, pixel) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x, y) = (index as f32 % size, (index as f32 / size).floor());
        let distance = (x + 0.5 - center).hypot(y + 0.5 - center);
        // A dark ring keeps the dot apart from the icon.
        if distance < radius {
            *pixel = [color[0], color[1], color[2], 255];
        } else if distance < radius + edge {
            *pixel = [12, 21, 52, 255];
        }
    }
    pixels
}

fn tooltip(look: &Look) -> String {
    format!("{TITLE}: {}", look.state)
}

/// The lines of the menu. Those without an event only inform.
fn menu(look: &Look) -> Vec<(String, Option<Event>)> {
    let mut lines = vec![
        ("Open N4TSULINK".to_owned(), Some(Event::Open)),
        (format!("Your link: {}", look.state), None),
        (look.switch.to_owned(), Some(Event::Switch)),
    ];
    if let Some(version) = &look.update {
        let restart = format!("Restart to update to {version}");
        lines.push((restart, Some(Event::Restart)));
    }
    lines.push(("Quit N4TSULINK".to_owned(), Some(Event::Quit)));
    lines
}

pub struct Tray {
    look: Look,
    icon: system::Icon,
}

impl Tray {
    /// Returns none if this desktop shows no tray icons.
    pub fn new(runtime: &Handle, look: Look, caller: Arc<Caller>) -> Option<Self> {
        let icon = system::Icon::new(runtime, look.clone(), caller)?;
        Some(Self { look, icon })
    }

    pub fn show(&mut self, look: Look) {
        if look != self.look {
            self.icon.show(look.clone());
            self.look = look;
        }
    }
}

#[cfg(target_os = "linux")]
mod system {
    use std::time::Duration;

    use ksni::{MenuItem, TrayMethods as _, menu::StandardItem};

    use super::*;

    pub struct Icon {
        handle: ksni::Handle<Item>,
        runtime: Handle,
    }

    struct Item {
        look: Look,
        caller: Arc<Caller>,
    }

    impl Icon {
        pub fn new(runtime: &Handle, look: Look, caller: Arc<Caller>) -> Option<Self> {
            let item = Item { look, caller };
            let shown = runtime.block_on(async {
                // A desktop that does not answer must not keep the window from opening.
                tokio::time::timeout(Duration::from_secs(3), item.spawn()).await
            });
            Some(Self {
                handle: shown.ok()?.ok()?,
                runtime: runtime.clone(),
            })
        }

        pub fn show(&self, look: Look) {
            let handle = self.handle.clone();
            self.runtime.spawn(async move {
                handle.update(|item| item.look = look).await;
            });
        }
    }

    impl Drop for Icon {
        fn drop(&mut self) {
            let end = async {
                tokio::time::timeout(Duration::from_secs(1), self.handle.shutdown()).await
            };
            let _ = self.runtime.block_on(end);
        }
    }

    impl ksni::Tray for Item {
        fn id(&self) -> String {
            "n4tsulink".into()
        }

        fn title(&self) -> String {
            tooltip(&self.look)
        }

        fn tool_tip(&self) -> ksni::ToolTip {
            ksni::ToolTip {
                title: tooltip(&self.look),
                ..Default::default()
            }
        }

        fn icon_pixmap(&self) -> Vec<ksni::Icon> {
            let icon = |size| {
                let mut data = picture(size, self.look.online);
                for pixel in data.as_chunks_mut::<4>().0 {
                    pixel.rotate_right(1);
                }
                let size = size as i32;
                ksni::Icon {
                    width: size,
                    height: size,
                    data,
                }
            };
            [24, 32, 48].map(icon).into()
        }

        fn activate(&mut self, _x: i32, _y: i32) {
            self.caller.call(Event::Open);
        }

        fn menu(&self) -> Vec<MenuItem<Self>> {
            menu(&self.look)
                .into_iter()
                .map(|(label, event)| {
                    StandardItem {
                        label,
                        enabled: event.is_some(),
                        activate: Box::new(move |item: &mut Self| {
                            item.caller.call(event.unwrap_or(Event::Look));
                        }),
                        ..Default::default()
                    }
                    .into()
                })
                .collect()
        }
    }
}

#[cfg(windows)]
mod system {
    use std::sync::mpsc;

    use tray_icon::{
        MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
        menu::{Menu, MenuEvent, MenuItem},
    };
    use windows_sys::Win32::{
        System::Threading::GetCurrentThreadId,
        UI::WindowsAndMessaging::{
            DispatchMessageW, GetMessageW, MSG, PostThreadMessageW, TranslateMessage, WM_APP,
        },
    };

    use super::*;

    /// Windows ties an icon to one thread, which also has to fetch its messages.
    pub struct Icon {
        thread: u32,
        looks: mpsc::Sender<Option<Look>>,
        running: Option<std::thread::JoinHandle<()>>,
    }

    impl Icon {
        pub fn new(_runtime: &Handle, look: Look, caller: Arc<Caller>) -> Option<Self> {
            let (looks, changes) = mpsc::channel();
            let (started, ready) = mpsc::channel();
            let running = std::thread::spawn(move || {
                let icon = TrayIconBuilder::new()
                    .with_menu_on_left_click(false)
                    .build();
                let Ok(icon) = icon else {
                    return;
                };
                let opening = Arc::clone(&caller);
                TrayIconEvent::set_event_handler(Some(move |event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        opening.call(Event::Open);
                    }
                }));
                let choose = move |event: MenuEvent| {
                    let known = [Event::Open, Event::Switch, Event::Restart, Event::Quit];
                    let chosen = known
                        .iter()
                        .find(|known| event.id.0 == format!("{known:?}"));
                    if let Some(chosen) = chosen {
                        caller.call(*chosen);
                    }
                };
                MenuEvent::set_event_handler(Some(Arc::new(choose)));
                draw(&icon, &look);
                // SAFETY: It takes nothing and only returns a number.
                let _ = started.send(unsafe { GetCurrentThreadId() });
                let mut message = MSG::default();
                // SAFETY: The message lives as long as the loop, and no window is named.
                while unsafe { GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) } > 0 {
                    // SAFETY: GetMessageW has just filled the message.
                    unsafe {
                        TranslateMessage(&message);
                        DispatchMessageW(&message);
                    }
                    for change in changes.try_iter() {
                        match change {
                            Some(look) => draw(&icon, &look),
                            None => return,
                        }
                    }
                }
            });
            let thread = ready.recv().ok()?;
            Some(Self {
                thread,
                looks,
                running: Some(running),
            })
        }

        pub fn show(&self, look: Look) {
            self.tell(Some(look));
        }

        fn tell(&self, look: Option<Look>) {
            let _ = self.looks.send(look);
            // SAFETY: The message carries no pointers. If the thread is gone, nothing happens.
            unsafe { PostThreadMessageW(self.thread, WM_APP, 0, 0) };
        }
    }

    impl Drop for Icon {
        fn drop(&mut self) {
            self.tell(None);
            if let Some(running) = self.running.take() {
                let _ = running.join();
            }
        }
    }

    fn draw(icon: &TrayIcon, look: &Look) {
        let new = Menu::new();
        for (label, event) in menu(look) {
            let id = event.map(|event| format!("{event:?}")).unwrap_or_default();
            let _ = new.append(&MenuItem::with_id(id, label, event.is_some(), None));
        }
        icon.set_menu(Some(Box::new(new)));
        let _ = icon.set_tooltip(Some(tooltip(look)));
        let _ = icon.set_icon(tray_icon::Icon::from_rgba(picture(32, look.online), 32, 32).ok());
    }
}

/// Other systems have no icon, so closing the window quits.
#[cfg(not(any(target_os = "linux", windows)))]
mod system {
    use super::*;

    pub struct Icon;

    impl Icon {
        pub fn new(_runtime: &Handle, _look: Look, _caller: Arc<Caller>) -> Option<Self> {
            None
        }

        pub fn show(&self, _look: Look) {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_icon_and_the_menu_show_the_state() {
        for size in [24, 32, 48] {
            let (online, offline) = (picture(size, true), picture(size, false));
            assert_eq!(online.len(), (size * size * 4) as usize);
            assert_ne!(online, offline);
        }
        let mut look = Look {
            online: true,
            state: "Online",
            switch: "Go offline",
            update: None,
        };
        let events = |look: &Look| {
            menu(look)
                .into_iter()
                .filter_map(|(_, event)| event)
                .collect()
        };
        let plain: Vec<_> = events(&look);
        assert_eq!(plain, [Event::Open, Event::Switch, Event::Quit]);
        look.update = Some("9.9.9".into());
        let update: Vec<_> = events(&look);
        assert_eq!(
            update,
            [Event::Open, Event::Switch, Event::Restart, Event::Quit]
        );
    }
}
