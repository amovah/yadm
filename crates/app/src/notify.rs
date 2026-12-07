//! Download notifications: finished downloads and browser hand-offs.
//!
//! They are handled here, not in the main window, because the window may be
//! closed into the tray, which is exactly when they matter most. While the
//! window exists they show as an in-app toast; a system notification is added
//! when YADM is in the background (or always, with `notify_when_focused`), and
//! is the only one when the window is closed.

use crate::store::{AppStore, StoreEvent};
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::notification::Notification;
use gpui_kit::*;

pub fn init(cx: &mut App) {
    let store = AppStore::global(cx);
    cx.subscribe(&store, |store, ev, cx| {
        let settings = store.read(cx).settings();
        match ev {
            StoreEvent::Completed { id, name } if settings.notify_on_complete => {
                let tag = format!("complete-{id}");
                let id = id.clone();
                let toast = Notification::success(name.clone()).title("Download complete").action(move |_, _, _| {
                    let id = id.clone();
                    Button::new("reveal").label(crate::platform::REVEAL).on_click(move |_, _, cx| {
                        let store = AppStore::global(cx);
                        if let Some(p) = store.read(cx).download(&id).and_then(|d| d.local_path()) {
                            crate::platform::reveal(cx, &p);
                        }
                    })
                });
                post(cx, tag, "Download complete", name, toast);
            }
            StoreEvent::Handoff { id, name, started } if settings.notify_on_handoff => {
                let title = if *started { "Downloading" } else { "Added to queue" };
                let toast = Notification::info(name.clone()).title(title);
                post(cx, format!("handoff-{id}"), title, name, toast);
            }
            _ => {}
        }
    })
    .detach();
}

/// Shows `toast` in the main window, if there is one, and posts the system
/// notification when the window is closed, in the background, or the user
/// wants it always.
fn post(cx: &mut App, tag: String, title: &str, body: &str, toast: Notification) {
    let always = AppStore::global(cx).read(cx).settings().notify_when_focused;
    let system = crate::platform::system_notifications();
    let shown = cx.windows().first().is_some_and(|w| {
        w.update(cx, |_, window, cx| {
            // gpui-kit posts the system copy itself, so a click brings the window back.
            let toast = if system && (always || !window.is_window_active()) { toast.in_app_and_system() } else { toast };
            window.push_notification(toast, cx);
        })
        .is_ok()
    });
    if !shown && system {
        cx.show_system_notification(SystemNotification {
            tag: format!("yadm-{tag}").into(),
            title: title.to_string().into(),
            body: body.to_string().into(),
            actions: vec![],
        });
    }
}
