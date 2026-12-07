//! Status bar along the bottom of the content panel: live speeds, queue
//! counts and the quick bandwidth limit menu.

use super::root::AppView;
use crate::actions::{OpenBandwidthSettings, SetDownloadLimit};
use crate::theme::palette;
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::DropdownMenu as _;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _};
use crate::ui::kit::{Mirror as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use crate::ui::kit::dp;
use super::kit::PressableExt as _;
use rust_i18n::t;
use yadm_core::format;
use yadm_core::i18n::tn;

const LIMIT_PRESETS: [(&str, u64); 6] = [
    ("256 KB/s", 256),
    ("512 KB/s", 512),
    ("1 MB/s", 1024),
    ("2 MB/s", 2048),
    ("5 MB/s", 5120),
    ("10 MB/s", 10240),
];

impl AppView {
    pub(super) fn render_status_bar(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let snap = self.store.read(cx).snapshot().clone();
        let limit = self.store.read(cx).settings().max_download_limit;
        let p = palette(cx);
        let theme = cx.theme().clone();

        let limit_button = Button::new("speed-limit")
            .ghost()
            .small()
            .icon(Icon::new(Lucide::Gauge).text_color(if limit > 0 { p.yellow } else { theme.muted_foreground }))
            .label(if limit > 0 { t!("status.limit", speed = format::speed(limit)).into_owned() } else { t!("status.no_limit").into_owned() })
            .tooltip(t!("status.limit_tooltip").to_string())
            .dropdown_menu(move |menu, _, _| {
                let mut menu = menu.menu_with_check(t!("status.unlimited").to_string(), limit == 0, Box::new(SetDownloadLimit { bytes: 0 })).separator();
                for (label, kb) in LIMIT_PRESETS {
                    let bytes = kb * 1024;
                    menu = menu.menu_with_check(label, limit == bytes, Box::new(SetDownloadLimit { bytes }));
                }
                menu.separator().menu(t!("status.bandwidth_settings").to_string(), Box::new(OpenBandwidthSettings))
            }).pressable("speed-limit");

        let stat = |icon: Lucide, color: Hsla, text: String| {
            h_flex().gap_1p5().child(Icon::new(icon).small().text_color(color)).child(text)
        };
        let counts = match (snap.global.active, snap.global.waiting) {
            (0, 0) => None,
            (a, 0) => Some(tn("status.downloading", a as u64)),
            (0, w) => Some(tn("status.queued", w as u64)),
            (a, w) => Some(format!("{} · {}", tn("status.downloading", a as u64), tn("status.queued", w as u64))),
        };

        h_flex()
            .h(dp(38.))
            .flex_shrink_0()
            .ps(rems(1.))
            .pe(rems(0.5))
            .gap_5()
            .border_t_1()
            .border_color(theme.border)
            .text_sm()
            .child(stat(Lucide::ArrowDown, p.accent, format::speed(snap.global.dl_speed)))
            // Upload only happens while torrents download or seed.
            .when(snap.global.ul_speed > 0, |this| {
                this.child(stat(Lucide::ArrowUp, p.green, format::speed(snap.global.ul_speed)).text_color(theme.muted_foreground))
            })
            .when_some(counts, |this, c| this.child(div().text_color(theme.muted_foreground).child(c)))
            .child(div().flex_1())
            .child(limit_button)
            .into_any_element()
    }
}
