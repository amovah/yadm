//! ⌘K command palette.

use super::root::AppView;
use crate::actions::*;
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::command::{Command, CommandGroup, CommandItem, CommandState};
use gpui_kit::*;
use crate::ui::kit::dp;
use rust_i18n::t;
use std::cell::Cell;

pub fn open(view: &mut AppView, window: &mut Window, cx: &mut Context<AppView>) {
    let state = cx.new(|cx| CommandState::new(window, cx));
    let downloads: Vec<(String, String)> = view
        .store
        .read(cx)
        .snapshot()
        .downloads
        .iter()
        .take(200)
        .map(|d| (d.id.clone(), d.name.clone()))
        .collect();
    let this = cx.entity().downgrade();
    let first = Cell::new(true);
    window.open_dialog(cx, move |dialog, window, cx| {
        if first.replace(false) {
            state.update(cx, |s, cx| s.focus(window, cx));
        }
        // English keywords stay so a command is also found by its English name.
        let item = |key: &str, icon: Lucide, action: Box<dyn Action>, keys: &[&str]| {
            CommandItem::new().label(t!(key).into_owned()).icon(icon).action(action).keywords(keys.iter().map(|k| k.to_string()).chain([t!(key, locale = "en").into_owned()]))
        };
        let actions = CommandGroup::new().label(t!("palette.group.actions").into_owned()).items([
            item("palette.new_download", Lucide::Plus, Box::new(NewDownload), &["add", "url", "link"]),
            item("palette.pause_all", Lucide::Pause, Box::new(PauseAll), &["stop"]),
            item("palette.resume_all", Lucide::Play, Box::new(ResumeAll), &["start", "continue"]),
            item("palette.clear_completed", Lucide::ListX, Box::new(ClearFinished), &["clean", "remove"]),
            item("palette.open_folder", Lucide::FolderOpen, Box::new(OpenDownloadsFolder), &["finder"]),
            item("palette.switch_theme", Lucide::SunMoon, Box::new(CycleTheme), &["dark", "light", "appearance"]),
            item("palette.remove_limit", Lucide::Gauge, Box::new(SetDownloadLimit { bytes: 0 }), &["bandwidth", "unlimited", "throttle"]),
            item("palette.bandwidth_settings", Lucide::Gauge, Box::new(OpenBandwidthSettings), &["speed", "limit", "throttle"]),
            item("palette.settings", Lucide::Settings, Box::new(OpenSettings), &["preferences"]),
            item("palette.check_updates", Lucide::RefreshCw, Box::new(CheckForUpdates), &["update", "upgrade", "version", "new"]),
        ]);
        let nav = CommandGroup::new().label(t!("palette.group.go_to").into_owned()).items([
            item("palette.all", Lucide::Inbox, Box::new(ShowAll), &[]),
            item("palette.downloading", Lucide::CircleArrowDown, Box::new(ShowActive), &["active"]),
            item("palette.queued", Lucide::CircleDashed, Box::new(ShowQueued), &["waiting"]),
            item("palette.paused", Lucide::CirclePause, Box::new(ShowPaused), &[]),
            item("palette.completed", Lucide::CircleCheck, Box::new(ShowCompleted), &["done", "finished"]),
            item("palette.failed", Lucide::CircleX, Box::new(ShowFailed), &["error"]),
        ]);
        let ids: Vec<String> = downloads.iter().map(|(id, _)| id.clone()).collect();
        let items = CommandGroup::new()
            .label(t!("palette.group.downloads").into_owned())
            .items(downloads.iter().map(|(_, name)| CommandItem::new().label(name.clone()).icon(Lucide::File).action(Box::new(ToggleDetails))));
        let this = this.clone();
        dialog.entrance(gpui_kit::component::dialog::DialogEntrance::FadeSlide).w(dp(640.)).close_button(false).child(
            Command::new(&state)
                .placeholder(t!("palette.placeholder").into_owned())
                .group(actions)
                .group(nav)
                .group(items)
                .on_confirm(move |ix, window, cx| {
                    window.close_dialog(cx);
                    if ix.section == 2
                        && let Some(id) = ids.get(ix.row).cloned()
                    {
                        this.update(cx, |view, cx| {
                            view.cursor = Some(id);
                            view.detail_open = true;
                            cx.notify();
                        })
                        .ok();
                    }
                })
                .on_cancel(|window, cx| window.close_dialog(cx)),
        )
    });
}
