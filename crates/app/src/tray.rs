//! Menu bar item (macOS) / system tray icon (Windows) showing live
//! speed with quick controls.

use crate::actions::{InstallUpdate, NewDownload, PauseAll, Quit, ResumeAll};
use crate::store::AppStore;
use gpui_kit::*;
use rust_i18n::t;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use yadm_core::format;

static ACTIVE: AtomicBool = AtomicBool::new(false);

/// Whether the tray icon is currently shown, i.e. a closed window can be
/// brought back through it.
pub fn is_active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

pub struct Tray {
    icon: TrayIcon,
    last_title: String,
}

fn glyph() -> tray_icon::Icon {
    use crate::tray_glyph::{N, rgba};
    tray_icon::Icon::from_rgba(rgba(!cfg!(target_os = "macos")), N as u32, N as u32).expect("tray icon")
}

impl Tray {
    /// `update`: the version of a downloaded update, offered as "Restart to update".
    pub fn new(update: Option<&str>) -> anyhow::Result<(Self, Vec<(tray_icon::menu::MenuId, &'static str)>)> {
        let show = MenuItem::new(t!("tray.show"), true, None);
        let add = MenuItem::new(t!("menu.new_download"), true, None);
        let pause = MenuItem::new(t!("menu.pause_all"), true, None);
        let resume = MenuItem::new(t!("menu.resume_all"), true, None);
        let quit = MenuItem::new(t!("menu.quit"), true, None);
        let menu = Menu::new();
        let mut ids = vec![];
        if let Some(version) = update {
            let restart = MenuItem::new(t!("tray.restart_update", version = version), true, None);
            menu.append_items(&[&restart, &PredefinedMenuItem::separator()])?;
            ids.push((restart.id().clone(), "update"));
        }
        menu.append_items(&[&show, &add, &PredefinedMenuItem::separator(), &pause, &resume, &PredefinedMenuItem::separator(), &quit])?;
        ids.extend([
            (show.id().clone(), "show"),
            (add.id().clone(), "add"),
            (pause.id().clone(), "pause"),
            (resume.id().clone(), "resume"),
            (quit.id().clone(), "quit"),
        ]);
        let icon = TrayIconBuilder::new()
            .with_icon(glyph())
            .with_icon_as_template(true)
            // Windows convention: left click opens the app, right click the menu.
            .with_menu_on_left_click(cfg!(target_os = "macos"))
            .with_menu(Box::new(menu))
            .with_tooltip("YADM")
            .build()?;
        Ok((Self { icon, last_title: String::new() }, ids))
    }

    fn set_speed(&mut self, dl: u64, active: bool) {
        let title = if active && dl > 0 { format!(" {}", format::speed(dl)) } else { String::new() };
        if title != self.last_title {
            // Titles show next to the icon on macOS only; the tooltip works on Windows.
            self.icon.set_title(if title.is_empty() { None } else { Some(title.clone()) });
            let tip = if title.is_empty() { "YADM".to_string() } else { format!("YADM —{title}") };
            if let Err(e) = self.icon.set_tooltip(Some(tip)) {
                tracing::debug!("tray tooltip: {e}");
            }
            self.last_title = title;
        }
    }
}

/// Creates the tray (if enabled) and keeps it in sync with the store.
pub fn start(cx: &mut App) {
    let store = AppStore::global(cx);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let mut tray: Option<(Tray, Vec<(tray_icon::menu::MenuId, &'static str)>)> = None;
        let mut lang = yadm_core::i18n::locale();
        let mut ready: Option<String> = None;
        loop {
            cx.background_executor().timer(Duration::from_millis(400)).await;
            let keep = cx.update(|cx| {
                let s = store.read(cx);
                let want = s.settings().show_tray;
                let (dl, active) = (s.snapshot().global.dl_speed, s.snapshot().global.active > 0);
                // The menu's labels are fixed once built: rebuild it in the new language.
                let now = yadm_core::i18n::locale();
                if now != lang {
                    lang = now;
                    tray = None;
                }
                // Likewise when an update becomes ready to install.
                let update = match s.update() {
                    yadm_core::selfupdate::UpdateStatus::Ready { version } => Some(version.clone()),
                    _ => None,
                };
                if update != ready {
                    ready = update;
                    tray = None;
                }
                match (&mut tray, want) {
                    (None, true) => match Tray::new(ready.as_deref()) {
                        Ok(t) => tray = Some(t),
                        Err(e) => tracing::warn!("tray icon unavailable: {e:#}"),
                    },
                    (Some(_), false) => tray = None,
                    _ => {}
                }
                ACTIVE.store(tray.is_some(), Ordering::Relaxed);
                if let Some((t, ids)) = &mut tray {
                    t.set_speed(dl, active);
                    while let Ok(ev) = TrayIconEvent::receiver().try_recv() {
                        if !cfg!(target_os = "macos")
                            && let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = ev
                        {
                            crate::show_main_window(cx);
                        }
                    }
                    while let Ok(ev) = MenuEvent::receiver().try_recv() {
                        let Some((_, what)) = ids.iter().find(|(id, _)| *id == ev.id) else { continue };
                        match *what {
                            "show" => crate::show_main_window(cx),
                            "add" => {
                                crate::show_main_window(cx);
                                if let Some(w) = cx.windows().first() {
                                    w.update(cx, |_, window, cx| window.dispatch_action(Box::new(NewDownload), cx)).ok();
                                }
                            }
                            "pause" => cx.dispatch_action(&PauseAll),
                            "resume" => cx.dispatch_action(&ResumeAll),
                            "quit" => cx.dispatch_action(&Quit),
                            "update" => cx.dispatch_action(&InstallUpdate),
                            _ => {}
                        }
                    }
                }
                true
            });
            if !keep {
                break;
            }
        }
    })
    .detach();
}
