//! System tray icon on Linux, over the StatusNotifierItem D-Bus protocol.
//!
//! KDE, Xfce, Cinnamon and others show these natively; GNOME needs the
//! AppIndicator extension (enabled by default on Ubuntu). No GTK involved: ksni
//! runs the D-Bus service on its own thread and hands clicks back through a
//! channel that the gpui side drains.

use crate::actions::{InstallUpdate, NewDownload, PauseAll, Quit, ResumeAll};
use crate::store::AppStore;
use crate::tray_glyph::{N, rgba};
use gpui_kit::*;
use rust_i18n::t;
use ksni::blocking::{Handle, TrayMethods as _};
use ksni::menu::StandardItem;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};
use yadm_core::format;

/// How long a missing tray host is retried after startup.
const STARTUP_GRACE: Duration = Duration::from_secs(15);

static ACTIVE: AtomicBool = AtomicBool::new(false);

/// Whether the tray icon is currently shown, i.e. a closed window can be
/// brought back through it.
pub fn is_active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

#[derive(Clone, Copy)]
enum Click {
    Show,
    Add,
    Pause,
    Resume,
    Quit,
    Update,
}

struct YadmTray {
    tx: Sender<Click>,
    /// Live speed shown in the tooltip, empty when idle.
    speed: String,
    icon: Vec<ksni::Icon>,
    /// Version of a downloaded update, offered as "Restart to update".
    update: Option<String>,
}

impl ksni::Tray for YadmTray {
    fn id(&self) -> String {
        "dev.yadm.app".into()
    }

    fn title(&self) -> String {
        "YADM".into()
    }

    fn category(&self) -> ksni::Category {
        ksni::Category::ApplicationStatus
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        self.icon.clone()
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: if self.speed.is_empty() { "YADM".into() } else { format!("YADM — {}", self.speed) },
            ..Default::default()
        }
    }

    // Left click opens the window, like on Windows; the menu is on right click.
    fn activate(&mut self, _x: i32, _y: i32) {
        let _ = self.tx.send(Click::Show);
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        let item = |label: &str, click: Click| -> ksni::MenuItem<Self> {
            StandardItem {
                label: label.into(),
                activate: Box::new(move |t: &mut Self| {
                    let _ = t.tx.send(click);
                }),
                ..Default::default()
            }
            .into()
        };
        let mut items = vec![];
        if let Some(version) = &self.update {
            items.push(item(&t!("tray.restart_update", version = version), Click::Update));
            items.push(ksni::MenuItem::Separator);
        }
        items.extend([
            item(&t!("tray.show"), Click::Show),
            item(&t!("menu.new_download"), Click::Add),
            ksni::MenuItem::Separator,
            item(&t!("menu.pause_all"), Click::Pause),
            item(&t!("menu.resume_all"), Click::Resume),
            ksni::MenuItem::Separator,
            item(&t!("menu.quit"), Click::Quit),
        ]);
        items
    }
}

/// The glyph as ARGB32 in network byte order, which is what SNI expects.
fn icon() -> Vec<ksni::Icon> {
    let data = rgba(true).chunks_exact(4).flat_map(|p| [p[3], p[0], p[1], p[2]]).collect();
    vec![ksni::Icon { width: N as i32, height: N as i32, data }]
}

fn spawn() -> anyhow::Result<(Handle<YadmTray>, Receiver<Click>)> {
    let (tx, rx) = channel();
    let handle = YadmTray { tx, speed: String::new(), icon: icon(), update: None }.spawn()?;
    Ok((handle, rx))
}

/// Creates the tray (if enabled) and keeps it in sync with the store.
pub fn start(cx: &mut App) {
    let store = AppStore::global(cx);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let mut tray: Option<(Handle<YadmTray>, Receiver<Click>)> = None;
        // Don't retry every tick when the desktop has no tray host, except
        // early on: at login the host can come up after YADM does.
        let started = Instant::now();
        let mut failed = false;
        let mut retry_at = started;
        let mut last_speed = String::new();
        let mut last_update: Option<String> = None;
        let mut lang = yadm_core::i18n::locale();
        loop {
            cx.background_executor().timer(Duration::from_millis(400)).await;
            cx.update(|cx| {
                let s = store.read(cx);
                let want = s.settings().show_tray;
                let g = &s.snapshot().global;
                let speed = if g.active > 0 && g.dl_speed > 0 { format::speed(g.dl_speed) } else { String::new() };
                let update = match s.update() {
                    yadm_core::selfupdate::UpdateStatus::Ready { version } => Some(version.clone()),
                    _ => None,
                };
                match (&tray, want) {
                    (None, true) if !failed && Instant::now() >= retry_at => {
                        match spawn() {
                            Ok(t) => tray = Some(t),
                            Err(_) if started.elapsed() < STARTUP_GRACE => retry_at = Instant::now() + Duration::from_secs(2),
                            Err(e) => {
                                failed = true;
                                tracing::warn!(
                                    "tray icon unavailable (on GNOME, enable the AppIndicator extension): {e}"
                                );
                            }
                        }
                    }
                    (Some((h, _)), false) => {
                        h.shutdown();
                        tray = None;
                    }
                    (None, false) => failed = false,
                    _ => {}
                }
                // The tray host can go away (e.g. the extension is turned off).
                if tray.as_ref().is_some_and(|(h, _)| h.is_closed()) {
                    tray = None;
                }
                ACTIVE.store(tray.is_some(), Ordering::Relaxed);
                let Some((handle, rx)) = &tray else { return };
                // ksni asks for the menu again after an update, in the new language.
                let now = yadm_core::i18n::locale();
                if speed != last_speed || now != lang || update != last_update {
                    handle.update(|t| {
                        t.speed = speed.clone();
                        t.update = update.clone();
                    });
                    last_speed = speed;
                    lang = now;
                    last_update = update;
                }
                let clicks: Vec<Click> = rx.try_iter().collect();
                for click in clicks {
                    match click {
                        Click::Show => crate::show_main_window(cx),
                        Click::Add => {
                            crate::show_main_window(cx);
                            if let Some(w) = cx.windows().first() {
                                w.update(cx, |_, window, cx| window.dispatch_action(Box::new(NewDownload), cx)).ok();
                            }
                        }
                        Click::Pause => cx.dispatch_action(&PauseAll),
                        Click::Resume => cx.dispatch_action(&ResumeAll),
                        Click::Quit => cx.dispatch_action(&Quit),
                        Click::Update => cx.dispatch_action(&InstallUpdate),
                    }
                }
            });
        }
    })
    .detach();
}
