//! YADM — a Linear-style download manager on gpui + aria2.

// No console window behind the app in Windows release builds.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod actions;
mod autostart;
mod clipboard;
mod fonts;
mod notify;
mod platform;
mod single_instance;
mod store;
mod theme;
#[cfg(any(target_os = "macos", windows))]
mod tray;
#[cfg(target_os = "linux")]
#[path = "tray_linux.rs"]
mod tray;
/// No tray elsewhere (see [`platform::HAS_TRAY`]): closing the window quits.
#[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
mod tray {
    pub fn start(_: &mut gpui_kit::App) {}
    pub fn is_active() -> bool {
        false
    }
}
#[cfg(any(target_os = "macos", windows, target_os = "linux"))]
mod tray_glyph;
mod ui;
mod update;

use actions::*;
use gpui_kit::component::TitleBar;
use gpui_kit::*;
use rust_i18n::t;
use std::time::Duration;
use store::{AppStore, StoreEvent};
use ui::AppView;
use ui::kit::dp;
use yadm_core::{Engine, Paths, Settings};

// UI strings from `locales/` (see `yadm_core::i18n`).
rust_i18n::i18n!("../../locales", fallback = "en");

pub fn open_main_window(cx: &mut App) {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::centered(size(dp(1360.), dp(860.)), cx)),
        window_min_size: Some(size(dp(960.), dp(600.))),
        titlebar: Some(TitlebarOptions {
            traffic_light_position: Some(point(px(16.), px(14.))),
            // The window manager shows this, e.g. in GNOME's "“YADM” is ready".
            title: Some("YADM".into()),
            ..TitleBar::title_bar_options()
        }),
        app_id: Some("dev.yadm.app".into()),
        ..Default::default()
    };
    let result = gpui_kit::open_window(options, cx, |window, cx| {
        window.on_window_should_close(cx, should_close_window);
        cx.new(|cx| AppView::new(window, cx))
    });
    if let Err(e) = result {
        tracing::error!("failed to open window: {e:#}");
    }
}

/// Brings the main window forward, opening it if it was closed to the tray.
pub fn show_main_window(cx: &mut App) {
    cx.activate(true);
    if let Some(w) = cx.windows().first() {
        w.update(cx, |_, window, _| window.activate_window()).ok();
    } else {
        open_main_window(cx);
    }
}

/// Close-button policy. With "close to tray" the app keeps downloading in the
/// background: macOS hides it (the Dock and menu bar bring it back), other
/// platforms close the window and the tray icon reopens it. Returns whether
/// the window should actually close.
pub fn should_close_window(window: &mut Window, cx: &mut App) -> bool {
    // This runs inside the window's own update, where dispatching an action
    // can't re-enter the window ("window not found"); quit once it's done.
    if !AppStore::global(cx).read(cx).settings().close_to_tray {
        cx.defer(quit);
        return false;
    }
    if platform::IS_MAC {
        window.minimize_window();
        cx.hide();
        false
    } else if tray::is_active() {
        true
    } else {
        // No tray icon to come back through: quitting beats an invisible app.
        cx.defer(quit);
        false
    }
}

/// ⌘W / Ctrl+W: put the window away without quitting.
fn hide_window(cx: &mut App) {
    if platform::IS_MAC {
        cx.hide();
        return;
    }
    let Some(w) = cx.active_window().or_else(|| cx.windows().first().copied()) else { return };
    let to_tray = tray::is_active();
    // Actions run while the window is being updated; touch it afterwards.
    cx.defer(move |cx| {
        w.update(cx, |_, window, _| if to_tray { window.remove_window() } else { window.minimize_window() }).ok();
    });
}

/// Login start on Windows/Linux: run from the tray without opening the
/// window. If no tray icon comes up (no StatusNotifierItem host, or the icon
/// turned off) open the window, rather than leaving YADM running out of reach.
fn start_in_tray(cx: &mut App) {
    if !AppStore::global(cx).read(cx).settings().show_tray {
        open_main_window(cx);
        return;
    }
    cx.spawn(async |cx: &mut AsyncApp| {
        // The tray host may come up a little after the session starts.
        for _ in 0..30 {
            if cx.update(|_| tray::is_active()) {
                return;
            }
            cx.background_executor().timer(Duration::from_millis(500)).await;
        }
        cx.update(|cx| {
            // A browser request may have opened it meanwhile.
            if cx.windows().is_empty() {
                open_main_window(cx);
            }
        });
    })
    .detach();
}

/// Browser hand-offs and pairing are answered in the main window. If it's
/// closed into the tray, open it and replay the request to the new window.
fn reopen_for_browser_requests(cx: &mut App) {
    let store = AppStore::global(cx);
    cx.subscribe(&store, |store, ev, cx| {
        if !cx.windows().is_empty() {
            return;
        }
        let replay = match ev {
            StoreEvent::BrowserRequest(req) => StoreEvent::BrowserRequest(req.clone()),
            StoreEvent::PairRequest { id, browser } => StoreEvent::PairRequest { id: *id, browser: browser.clone() },
            _ => return,
        };
        cx.defer(move |cx| {
            open_main_window(cx);
            store.update(cx, |_, cx| cx.emit(replay));
        });
    })
    .detach();
}

/// Runs `action` in the main window, e.g. one that needs it for a dialog.
fn dispatch_to_window(cx: &mut App, action: Box<dyn Action>) {
    if let Some(w) = cx.windows().first() {
        w.update(cx, |_, window, cx| window.dispatch_action(action, cx)).ok();
    }
}

fn quit(cx: &mut App) {
    quit_with(cx, Duration::from_secs(4));
}

/// Stops the engine (waiting up to `timeout` for aria2 to save its session) and quits.
pub fn quit_with(cx: &mut App, timeout: Duration) {
    let engine = AppStore::global(cx).read(cx).engine().clone();
    engine.shutdown_blocking(timeout);
    cx.quit();
}

/// Switches the UI language while running: menus are rebuilt and every window
/// redrawn (the tray notices on its next tick). Views that keep text in state,
/// such as input placeholders, refresh themselves on
/// `SettingsEvent::LanguageChanged`.
pub fn set_language(preference: Option<&str>, cx: &mut App) {
    yadm_core::i18n::set(preference);
    ui::kit::sync_direction();
    set_menus(cx);
    // Persian and Arabic use a different interface font.
    let pref = AppStore::global(cx).read(cx).settings().theme;
    theme::apply(pref, cx);
    cx.refresh_windows();
}

fn set_menus(cx: &mut App) {
    cx.set_menus([
        Menu {
            name: "YADM".into(),
            items: vec![
                MenuItem::action(t!("menu.settings"), OpenSettings),
                MenuItem::action(t!("menu.check_updates"), CheckForUpdates),
                MenuItem::separator(),
                MenuItem::action(t!("menu.hide"), HideWindow),
                MenuItem::action(t!("menu.quit"), Quit),
            ],
            disabled: false,
        },
        Menu {
            name: t!("menu.file").into(),
            items: vec![
                MenuItem::action(t!("menu.new_download"), NewDownload),
                MenuItem::action(t!("menu.command_palette"), OpenCommandPalette),
                MenuItem::separator(),
                MenuItem::action(t!("menu.pause_all"), PauseAll),
                MenuItem::action(t!("menu.resume_all"), ResumeAll),
                MenuItem::action(t!("menu.clear_completed"), ClearFinished),
            ],
            disabled: false,
        },
        Menu {
            name: t!("menu.view").into(),
            items: vec![
                MenuItem::action(t!("menu.all_downloads"), ShowAll),
                MenuItem::action(t!("menu.downloading"), ShowActive),
                MenuItem::action(t!("menu.queued"), ShowQueued),
                MenuItem::action(t!("menu.paused"), ShowPaused),
                MenuItem::action(t!("menu.completed"), ShowCompleted),
                MenuItem::action(t!("menu.failed"), ShowFailed),
                MenuItem::separator(),
                MenuItem::action(t!("menu.switch_theme"), CycleTheme),
            ],
            disabled: false,
        },
    ]);
}

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();

    #[cfg(target_os = "linux")]
    platform::register_desktop_entry();

    let paths = Paths::system();
    let settings = Settings::load(&paths.settings());
    yadm_core::i18n::init(settings.language.as_deref());
    ui::kit::sync_direction();
    autostart::sync(settings.launch_at_login);
    // Launched by the login item: start in the background.
    let hidden = std::env::args().skip(1).any(|a| a == autostart::HIDDEN_ARG);
    // Before anything touches the database or starts aria2.
    let instance = single_instance::acquire_or_exit(&paths.data_dir, hidden);
    let engine = Engine::start(paths, settings.clone());

    // The tray keeps YADM alive with no window open.
    let app = gpui_kit::application().with_assets(gpui_kit::assets::AllAssets).with_quit_mode(QuitMode::Explicit);
    app.on_reopen(|cx| {
        if cx.windows().is_empty() {
            open_main_window(cx);
        }
        cx.activate(true);
    });
    app.run(move |cx| {
        // Before any window or notification. Windows drops every system
        // notification from an unpackaged app without an AppUserModelID, and
        // Linux shows this name on them.
        cx.set_app_identity("dev.yadm.app", "YADM");
        gpui_kit::init(cx);
        fonts::load(cx);
        ui::kit::set_ui_scale(settings.ui_scale);
        theme::init(settings.theme, cx);
        actions::bind(cx);
        ui::add::bind(cx);
        store::new_store(engine, settings, cx);

        cx.on_action(|_: &Quit, cx| quit(cx));
        cx.on_action(|_: &HideWindow, cx| hide_window(cx));
        // Only reached with no window open (closed to the tray): open it and
        // let its handler check and show the result in Settings.
        cx.on_action(|_: &CheckForUpdates, cx| {
            show_main_window(cx);
            cx.defer(|cx| dispatch_to_window(cx, Box::new(CheckForUpdates)));
        });
        cx.on_action(|_: &InstallUpdate, cx| {
            show_main_window(cx);
            cx.defer(|cx| dispatch_to_window(cx, Box::new(InstallUpdate)));
        });
        set_menus(cx);

        tray::start(cx);
        if !hidden {
            open_main_window(cx);
            cx.activate(true);
        } else if platform::IS_MAC {
            // Like closing to the menu bar: the window stays (and with it
            // notifications and browser requests); the Dock brings it back.
            open_main_window(cx);
            cx.hide();
        } else {
            start_in_tray(cx);
        }
        reopen_for_browser_requests(cx);
        notify::init(cx);
        // After gpui_kit::init, whose handler this replaces (see notify::on_response).
        cx.on_system_notification_response(notify::on_response);
        if let Some(instance) = instance {
            instance.listen(cx, show_main_window);
        }
    });
}
