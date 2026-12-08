//! System notifications for downloads: added, started, finished, failed.
//!
//! Handled at app level rather than in the main window, so they're posted
//! whether the window is in front, in the background or closed into the tray.
//! They always go to the OS notification center; only where YADM can't post
//! one (a macOS build outside `YADM.app`) do they fall back to in-app toasts.
//!
//! A download that starts right after it's added only says "Downloading":
//! "added" waits [`ADD_GRACE`] and is dropped if the download started by then.
//! Several downloads added or started together share one notification.
//!
//! It also announces a new YADM version, and after an update whether it worked.

use crate::store::{AppStore, StoreEvent};
use rust_i18n::t;
use yadm_core::i18n::tn;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::notification::Notification;
use gpui_kit::*;
use std::time::Duration;
use yadm_core::selfupdate::{UpdateCommand, UpdateStatus};

/// How long an added download may take to start before "added" is shown.
const ADD_GRACE: Duration = Duration::from_millis(2500);
/// Starts this close together are announced together.
const START_BATCH: Duration = Duration::from_millis(700);

/// Downloads waiting to be announced, as `(id, name)`.
#[derive(Default)]
struct Pending {
    added: Vec<(String, String)>,
    started: Vec<(String, String)>,
    added_flush: Option<Task<()>>,
    started_flush: Option<Task<()>>,
}

impl Global for Pending {}

impl Pending {
    fn forget(&mut self, id: &str) {
        self.added.retain(|(i, _)| i != id);
        self.started.retain(|(i, _)| i != id);
    }
}

/// Identifies YADM's notifications, so one for the same download replaces the last.
struct DownloadNote;

pub fn init(cx: &mut App) {
    cx.set_global(Pending::default());
    let store = AppStore::global(cx);
    cx.subscribe(&store, |store, ev, cx| {
        let s = store.read(cx).settings();
        let (on_add, on_start, on_complete) = (s.notify_on_add, s.notify_on_start, s.notify_on_complete);
        match ev {
            StoreEvent::Added { id, name } if on_add => {
                cx.global_mut::<Pending>().added.push((id.clone(), name.clone()));
                schedule(cx, ADD_GRACE, |p| &mut p.added_flush, flush_added);
            }
            StoreEvent::Started { id, name } if on_start => {
                let pending = cx.global_mut::<Pending>();
                pending.forget(id);
                pending.started.push((id.clone(), name.clone()));
                schedule(cx, START_BATCH, |p| &mut p.started_flush, flush_started);
            }
            StoreEvent::Completed { id, name } => {
                cx.global_mut::<Pending>().forget(id);
                if on_complete {
                    let reveal = (format!("{REVEAL_ACTION}{id}"), crate::platform::reveal_label());
                    post(cx, id, Notification::success, &t!("notify.complete"), name, Some(reveal));
                }
            }
            StoreEvent::Failed { id, name, error } => {
                cx.global_mut::<Pending>().forget(id);
                let body = if error.is_empty() { name.clone() } else { format!("{name}: {error}") };
                post(cx, id, Notification::error, &t!("notify.failed"), &body, None);
            }
            StoreEvent::Update(UpdateStatus::Available { release, manual_only, announce: true }) => {
                let action = match manual_only {
                    None => (UPDATE_INSTALL.to_string(), t!("update.install").into_owned()),
                    Some(_) => (UPDATE_OPEN.to_string(), t!("update.release_page").into_owned()),
                };
                let title = t!("notify.update_available", version = release.version);
                post(cx, UPDATE_KEY, Notification::info, &title, &t!("notify.update_available_body"), Some(action));
            }
            StoreEvent::UpdateResult(r) if r.ok => {
                post(cx, UPDATE_KEY, Notification::success, &t!("notify.updated", version = r.version), "", None);
            }
            StoreEvent::UpdateResult(r) => {
                post(cx, UPDATE_KEY, Notification::error, &t!("notify.update_failed", version = r.version), &r.detail, None);
            }
            _ => {}
        }
    })
    .detach();
}

/// Runs `flush` after `delay`, unless a flush is already on its way.
fn schedule(cx: &mut App, delay: Duration, slot: fn(&mut Pending) -> &mut Option<Task<()>>, flush: fn(&mut App)) {
    if slot(cx.global_mut::<Pending>()).is_some() {
        return;
    }
    let task = cx.spawn(async move |cx| {
        cx.background_executor().timer(delay).await;
        cx.update(|cx| {
            *slot(cx.global_mut::<Pending>()) = None;
            flush(cx);
        });
    });
    *slot(cx.global_mut::<Pending>()) = Some(task);
}

fn flush_added(cx: &mut App) {
    let added = std::mem::take(&mut cx.global_mut::<Pending>().added);
    match added.as_slice() {
        [] => {}
        [(id, name)] => post(cx, id, Notification::info, &t!("notify.added"), name, None),
        [(id, _), ..] => {
            let title = tn("notify.added_many", added.len() as u64);
            post(cx, &format!("added-{id}"), Notification::info, &title, &summary(&added), None);
        }
    }
}

fn flush_started(cx: &mut App) {
    let started = std::mem::take(&mut cx.global_mut::<Pending>().started);
    match started.as_slice() {
        [] => {}
        [(id, name)] => post(cx, id, Notification::info, &t!("notify.downloading"), name, None),
        [(id, _), ..] => {
            let title = tn("notify.downloading_many", started.len() as u64);
            post(cx, &format!("started-{id}"), Notification::info, &title, &summary(&started), None);
        }
    }
}

/// "a, b, c and 4 more".
fn summary(items: &[(String, String)]) -> String {
    const SHOWN: usize = 3;
    let names: Vec<&str> = items.iter().take(SHOWN).map(|(_, n)| n.as_str()).collect();
    let text = names.join(&t!("notify.separator"));
    if items.len() > SHOWN {
        return tn("notify.and_more", (items.len() - SHOWN) as u64).replace("%{names}", &text);
    }
    text
}

/// Tags of YADM's system notifications; [`on_response`] answers clicks on them.
const TAG_PREFIX: &str = "yadm-";
/// The "Show in folder" button on a finished download: `reveal:{id}`.
const REVEAL_ACTION: &str = "reveal:";
/// Notifications about YADM's own update share this key.
const UPDATE_KEY: &str = "update";
/// Download and install the available update.
const UPDATE_INSTALL: &str = "update:install";
/// Open the release page of an update this copy can't install itself.
const UPDATE_OPEN: &str = "update:open";

/// Posts to the OS notification center, whether or not the main window is
/// open; a click brings the window forward (reopening it from the tray).
/// `action` adds a button, as `(action id, label)`; [`run_action`] answers it.
/// Where YADM can't post system notifications it falls back to an in-app toast.
fn post(cx: &mut App, key: &str, kind: fn(String) -> Notification, title: &str, body: &str, action: Option<(String, String)>) {
    let tag = format!("{TAG_PREFIX}{key}");
    if crate::platform::system_notifications() {
        let actions = action
            .map(|(id, label)| SystemNotificationAction { id: id.into(), label: label.into() })
            .into_iter()
            .collect();
        cx.show_system_notification(SystemNotification {
            tag: tag.into(),
            title: title.to_string().into(),
            body: body.to_string().into(),
            actions,
        });
        return;
    }
    let Some(window) = cx.windows().first().copied() else { return };
    let mut note = kind(body.to_string()).id1::<DownloadNote>(ElementId::Name(tag.into())).title(title.to_string());
    if let Some((id, label)) = action {
        note = note.action(move |_, _, _| {
            let id = id.clone();
            Button::new("note-action").label(label.clone()).on_click(move |_, _, cx| run_action(cx, &id))
        });
    }
    window.update(cx, |_, window, cx| window.push_notification(note, cx)).ok();
}

/// Answers a click on one of YADM's system notifications: the body brings the
/// main window forward, Show in folder reveals the file.
///
/// gpui keeps one response handler and gpui-component installs its own in
/// `gpui_kit::init`; this replaces it, which is fine as long as every system
/// notification YADM posts goes through [`post`] rather than `Notification::system`.
pub fn on_response(response: SystemNotificationResponse, cx: &mut App) {
    if !response.tag.starts_with(TAG_PREFIX) {
        return;
    }
    cx.dismiss_system_notification(&response.tag);
    match response.action_id.as_deref() {
        Some(action) => run_action(cx, action),
        None => crate::show_main_window(cx),
    }
}

/// Answers a notification button, by its action id.
fn run_action(cx: &mut App, action: &str) {
    if let Some(id) = action.strip_prefix(REVEAL_ACTION) {
        reveal_download(cx, id);
    } else if action == UPDATE_INSTALL {
        let status = AppStore::global(cx).read(cx).update().clone();
        // After a restart the release is no longer known: look it up again.
        let cmd = match crate::update::next(&status) {
            Some(crate::update::Next::Download | crate::update::Next::Retry) => UpdateCommand::Download,
            _ => UpdateCommand::Check { manual: true },
        };
        crate::update::send(cmd, cx);
        crate::show_main_window(cx);
    } else if action == UPDATE_OPEN {
        let status = AppStore::global(cx).read(cx).update().clone();
        if let Some(crate::update::Next::OpenPage(url)) = crate::update::next(&status) {
            cx.open_url(&url);
        }
    }
}

fn reveal_download(cx: &mut App, id: &str) {
    let store = AppStore::global(cx);
    if let Some(p) = store.read(cx).download(id).and_then(|d| d.local_path()) {
        crate::platform::reveal(cx, &p);
    }
}
