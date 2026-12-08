//! The UI side of YADM's self-update (see `yadm_core::selfupdate`): what the
//! update button does in each state, its label and status line, and
//! restarting into a downloaded update.

use crate::store::{AppStore, StoreEvent};
use gpui_kit::component::WindowExt as _;
use gpui_kit::{App, Window};
use rust_i18n::t;
use std::time::Duration;
use yadm_core::selfupdate::{ApplyLaunch, UpdateCommand, UpdateStatus};
use yadm_core::{Command, State, ToastKind};

/// What the update button does now.
#[derive(Debug, Clone, PartialEq)]
pub enum Next {
    Download,
    Retry,
    Restart,
    /// This copy can't update itself: open the release page.
    OpenPage(String),
}

pub fn next(status: &UpdateStatus) -> Option<Next> {
    match status {
        UpdateStatus::Available { manual_only: None, .. } => Some(Next::Download),
        UpdateStatus::Available { release, manual_only: Some(_), .. } => Some(Next::OpenPage(release.notes_url.clone())),
        UpdateStatus::Error { release: Some(_), .. } => Some(Next::Retry),
        UpdateStatus::Ready { .. } => Some(Next::Restart),
        _ => None,
    }
}

pub fn label(next: &Next) -> String {
    match next {
        Next::Download => t!("update.install"),
        Next::Retry => t!("update.retry"),
        Next::Restart => t!("update.restart"),
        Next::OpenPage(_) => t!("update.release_page"),
    }
    .into_owned()
}

/// One line about the update, or `None` when there's nothing to say.
pub fn status_text(status: &UpdateStatus) -> Option<String> {
    Some(match status {
        UpdateStatus::Idle => return None,
        UpdateStatus::Checking => t!("update.status.checking").into_owned(),
        UpdateStatus::UpToDate { .. } => t!("update.status.up_to_date").into_owned(),
        UpdateStatus::Available { release, manual_only, .. } => {
            let s = t!("update.status.available", version = release.version).into_owned();
            match manual_only {
                Some(why) => format!("{s}. {why}"),
                None => s,
            }
        }
        UpdateStatus::Downloading { version, done, total } => {
            let percent = total.filter(|t| *t > 0).map(|t| (done * 100 / t).min(100)).unwrap_or(0);
            t!("update.status.downloading", version = version, percent = percent).into_owned()
        }
        UpdateStatus::Ready { version } => t!("update.status.ready", version = version).into_owned(),
        UpdateStatus::Error { message, .. } => message.clone(),
    })
}

/// The release page of the update being shown, if any.
pub fn release_page(status: &UpdateStatus) -> Option<&str> {
    match status {
        UpdateStatus::Available { release, .. } | UpdateStatus::Error { release: Some(release), .. } => Some(&release.notes_url),
        _ => None,
    }
}

/// The version an update is about, while there's one to show.
pub fn pending_version(status: &UpdateStatus) -> Option<&str> {
    match status {
        UpdateStatus::Available { release, .. } => Some(&release.version),
        UpdateStatus::Downloading { version, .. } | UpdateStatus::Ready { version } => Some(version),
        UpdateStatus::Error { release: Some(r), .. } => Some(&r.version),
        _ => None,
    }
}

pub fn send(cmd: UpdateCommand, cx: &App) {
    AppStore::global(cx).read(cx).send(Command::AppUpdate(cmd));
}

/// Runs the update button: download, retry, restart (asking first while
/// something is downloading) or open the release page.
pub fn act(window: &mut Window, cx: &mut App) {
    let status = AppStore::global(cx).read(cx).update().clone();
    match next(&status) {
        Some(Next::Download | Next::Retry) => send(UpdateCommand::Download, cx),
        Some(Next::OpenPage(url)) => cx.open_url(&url),
        Some(Next::Restart) => confirm_restart(window, cx),
        None => {}
    }
}

fn confirm_restart(window: &mut Window, cx: &mut App) {
    let busy = AppStore::global(cx).read(cx).snapshot().downloads.iter().any(|d| d.state == State::Active);
    if !busy {
        send(UpdateCommand::Apply, cx);
        return;
    }
    window.open_alert_dialog(cx, |alert, _, _| {
        alert
            .entrance(gpui_kit::component::dialog::DialogEntrance::FadeSlide)
            .title(t!("update.restart_title").to_string())
            .description(t!("update.restart_body").to_string())
            .show_cancel(true)
            .ok_text(t!("update.restart").to_string())
            .on_ok(|_, _, cx| {
                send(UpdateCommand::Apply, cx);
                true
            })
    });
}

/// Starts the helper that installs the update, then quits so it can.
pub fn restart_into(launch: ApplyLaunch, cx: &mut App) {
    let mut cmd = std::process::Command::new(&launch.program);
    cmd.args(&launch.args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    // Out of YADM's process group, so it outlives YADM.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
    }
    match cmd.spawn() {
        // aria2 saves its session and the database is flushed before quitting.
        Ok(_) => crate::quit_with(cx, Duration::from_secs(10)),
        Err(e) => {
            tracing::error!("starting the update helper failed: {e}");
            let message = format!("{e}");
            AppStore::global(cx).update(cx, |_, cx| cx.emit(StoreEvent::Toast(ToastKind::Error, message)));
        }
    }
}
