//! Left navigation: brand and "New download", the views and categories, and
//! a speed card pinned at the bottom (counts, engine, total speed, the speed
//! graph and the quick bandwidth limit).

use super::kit::{count_pill, mono, sparkline, state_color, status_dot, window_drag_area};
use super::root::{AppView, Nav};
use crate::actions::{HideWindow, OpenBandwidthSettings, OpenCommandPalette, OpenDownloadsFolder, OpenSettings, Quit, SetDownloadLimit};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::DropdownMenu as _;
use crate::theme::palette;
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, v_flex};
use crate::ui::kit::h_flex;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use crate::ui::kit::dp;
use super::kit::PressableExt as _;
use rust_i18n::t;
use yadm_core::i18n::tn;
use yadm_core::{Category, EngineStatus, State, format};

/// Width of the sidebar in design pixels.
pub const SIDEBAR_W: f32 = 272.;

const LIMIT_PRESETS: [(&str, u64); 6] = [
    ("256 KB/s", 256),
    ("512 KB/s", 512),
    ("1 MB/s", 1024),
    ("2 MB/s", 2048),
    ("5 MB/s", 5120),
    ("10 MB/s", 10240),
];

impl AppView {
    #[allow(clippy::too_many_arguments)]
    fn nav_item(
        &self,
        id: impl Into<ElementId>,
        dot: Option<Hsla>,
        label: SharedString,
        count: Option<usize>,
        height: f32,
        nav: Nav,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let active = self.nav == nav;
        let theme = cx.theme();
        let id = id.into();
        h_flex()
            .id(id.clone())
            .h(dp(height))
            .px(dp(12.))
            .gap(dp(12.))
            .rounded(dp(10.))
            .border_1()
            .border_color(if active { theme.border } else { transparent_black() })
            .cursor_pointer()
            .text_size(dp(15.))
            .text_color(if active { theme.sidebar_accent_foreground } else { theme.sidebar_foreground })
            .when(active, |this| this.bg(theme.sidebar_accent).font_weight(FontWeight::SEMIBOLD))
            .when(!active, |this| this.font_weight(FontWeight::MEDIUM))
            .hover(|this| this.bg(theme.sidebar_accent))
            .when_some(dot, |this, c| this.child(div().size(dp(8.)).flex_shrink_0().rounded_full().bg(c)))
            .child(div().flex_1().truncate().child(label))
            .when_some(count, |this, c| {
                if dot.is_some() {
                    this.child(count_pill(c, cx))
                } else {
                    this.child(mono(c.to_string()).text_size(dp(13.)).text_color(theme.muted_foreground))
                }
            })
            .on_click(cx.listener(move |this, _, window, cx| this.set_nav(nav, window, cx)))
            .pressable(id)
            .into_any_element()
    }

    pub(super) fn render_sidebar(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let snap = self.store.read(cx).snapshot().clone();
        let p = palette(cx);
        let count_state = |s: State| snap.downloads.iter().filter(|d| d.state == s).count();
        let count_cat = |c: Category| snap.downloads.iter().filter(|d| d.category == c).count();
        let theme = cx.theme().clone();

        let titlebar = window_drag_area("sidebar-titlebar");

        // Brand tile and the app menu, with search on the far side.
        let app_menu = Button::new("app-menu")
            .ghost()
            .child(
                h_flex()
                    .gap_1()
                    .child(div().text_size(dp(20.)).font_weight(FontWeight::BOLD).child("YADM"))
                    .child(Icon::new(Lucide::ChevronDown).xsmall().text_color(theme.muted_foreground)),
            )
            .dropdown_menu(|menu, _, _| {
                menu.menu(t!("nav.menu.settings").to_string(), Box::new(OpenSettings))
                    .menu(t!("nav.menu.open_folder").to_string(), Box::new(OpenDownloadsFolder))
                    .separator()
                    .menu(t!("nav.menu.hide").to_string(), Box::new(HideWindow))
                    .menu(t!("nav.menu.quit").to_string(), Box::new(Quit))
            })
            .pressable("app-menu");
        let brand = h_flex()
            .px(dp(8.))
            .gap(dp(8.))
            .child(
                div()
                    .size(dp(36.))
                    .flex_shrink_0()
                    .rounded(dp(10.))
                    .bg(p.accent)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(Icon::new(Lucide::ArrowDownToLine).text_color(white())),
            )
            .child(app_menu)
            .child(div().flex_1())
            .child(
                Button::new("sidebar-search")
                    .ghost()
                    .icon(Icon::new(Lucide::Search))
                    .tooltip(format!("{}  {}", t!("nav.search"), crate::platform::shortcut("⌘K")))
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(OpenCommandPalette), cx))
                    .pressable("sidebar-search"),
            );

        let new_download = Button::new("sidebar-new")
            .primary()
            .large()
            .w_full()
            .icon(Icon::new(Lucide::Plus))
            .label(t!("nav.new_download").to_string())
            .tooltip(crate::platform::shortcut("⌘N"))
            .on_click(cx.listener(|this, _, window, cx| this.new_download(window, cx)))
            .pressable("sidebar-new");

        let group_label = |label: SharedString| {
            div()
                .px(dp(12.))
                .pb(dp(6.))
                .text_size(dp(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.muted_foreground)
                .child(SharedString::from(label.to_uppercase()))
        };

        let mut view_items = vec![self.nav_item(
            "nav-all",
            Some(theme.foreground),
            Nav::All.title(),
            Some(snap.downloads.len()),
            44.,
            Nav::All,
            cx,
        )];
        for s in State::GROUPS {
            let id: &'static str = match s {
                State::Active => "nav-active",
                State::Queued => "nav-queued",
                State::Paused => "nav-paused",
                State::Failed => "nav-failed",
                _ => "nav-completed",
            };
            let color = state_color(s, &p, cx);
            view_items.push(self.nav_item(id, Some(color), Nav::State(s).title(), Some(count_state(s)), 44., Nav::State(s), cx));
        }
        let views = v_flex().gap(dp(4.)).child(group_label(t!("nav.views").to_string().into())).children(view_items);

        // Categories with downloads (or the one being viewed) are always listed;
        // empty ones hide behind a "Show N more" toggle.
        let mut cat_items = vec![];
        let mut hidden = 0;
        for c in Category::ALL {
            let n = count_cat(c);
            let visible = n > 0 || self.nav == Nav::Category(c);
            if !visible {
                hidden += 1;
                if !self.show_empty_categories {
                    continue;
                }
            }
            let id = ElementId::Name(format!("nav-cat-{}", c.as_str()).into());
            cat_items.push(self.nav_item(id, None, c.label().to_string().into(), Some(n), 40., Nav::Category(c), cx));
        }
        // With nothing downloaded there's nothing to browse by category.
        let any_visible = Category::ALL.len() > hidden;
        let expanded = self.show_empty_categories;
        let toggle = (hidden > 0 && any_visible).then(|| {
            h_flex()
                .id("nav-cat-toggle")
                .h(dp(40.))
                .px(dp(12.))
                .gap_2()
                .rounded(dp(10.))
                .cursor_pointer()
                .text_size(dp(14.))
                .text_color(theme.muted_foreground)
                .hover(|this| this.bg(theme.sidebar_accent))
                .child(Icon::new(if expanded { Lucide::ChevronUp } else { Lucide::ChevronDown }).small())
                .child(if expanded { t!("nav.show_less").into_owned() } else { tn("nav.show_more", hidden as u64) })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.show_empty_categories = !this.show_empty_categories;
                    cx.notify();
                }))
                .pressable("nav-cat-toggle")
        });
        let categories = any_visible.then(|| {
            v_flex()
                .gap(dp(4.))
                .child(group_label(t!("nav.categories").to_string().into()))
                .children(cat_items)
                .children(toggle)
        });

        v_flex()
            .w(dp(SIDEBAR_W))
            .h_full()
            .flex_shrink_0()
            .bg(theme.sidebar)
            .child(titlebar)
            .child(
                v_flex()
                    .px(dp(16.))
                    .pt(dp(if crate::platform::IS_MAC { 0. } else { 20. }))
                    .gap(dp(18.))
                    .child(brand)
                    .child(new_download),
            )
            .child(
                v_flex()
                    .id("sidebar-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(dp(16.))
                    .pt(dp(18.))
                    .gap(dp(18.))
                    .child(views)
                    .children(categories),
            )
            .children(self.render_update_card(cx))
            .child(self.render_speed_card(cx))
            .into_any_element()
    }

    /// A new YADM version: what's happening with it and one button to move it
    /// along (install, restart). Hidden when there's no update.
    fn render_update_card(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        use crate::update::{self, Next};
        use yadm_core::selfupdate::UpdateStatus;
        let status = self.store.read(cx).update().clone();
        let version = update::pending_version(&status)?.to_string();
        let theme = cx.theme().clone();
        let p = palette(cx);
        let line = update::status_text(&status).unwrap_or_default();
        let next = update::next(&status);
        let progress = match &status {
            UpdateStatus::Downloading { done, total: Some(t), .. } if *t > 0 => Some((*done as f32 / *t as f32).clamp(0., 1.)),
            UpdateStatus::Downloading { .. } => Some(0.),
            _ => None,
        };
        let button = next.map(|next| {
            Button::new("sidebar-update")
                .small()
                .when(!matches!(next, Next::OpenPage(_)), |b| b.primary())
                .label(update::label(&next))
                .on_click(|_, window, cx| update::act(window, cx))
                .pressable("sidebar-update")
        });
        Some(
            div()
                .px(dp(16.))
                .flex_shrink_0()
                .child(
                    v_flex()
                        .id("update-card")
                        .p(dp(12.))
                        .gap(dp(8.))
                        .rounded(dp(14.))
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.background)
                        .child(
                            h_flex()
                                .gap(dp(8.))
                                .child(Icon::new(Lucide::CircleArrowUp).text_color(p.accent))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(dp(13.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(t!("update.version", version = version).into_owned()),
                                )
                                .children(button),
                        )
                        .when_some(progress, |this, f| {
                            this.child(
                                div().h(dp(4.)).w_full().rounded_full().bg(p.track).child(div().h_full().rounded_full().bg(p.accent).w(relative(f))),
                            )
                        })
                        .child(div().text_size(dp(12.)).line_height(rems(1.35)).text_color(theme.muted_foreground).child(line)),
                )
                .into_any_element(),
        )
    }

    /// The card at the bottom of the sidebar: what's running, the engine,
    /// total speed with its recent history, and the speed limit menu.
    fn render_speed_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let store = self.store.read(cx);
        let snap = store.snapshot().clone();
        let history = store.speed_history();
        let limit = store.settings().max_download_limit;
        let p = palette(cx);
        let theme = cx.theme().clone();

        let counts = match (snap.global.active, snap.global.waiting) {
            (0, 0) => None,
            (a, 0) => Some(tn("status.downloading", a as u64)),
            (0, w) => Some(tn("status.queued", w as u64)),
            (a, w) => Some(format!("{} · {}", tn("status.downloading", a as u64), tn("status.queued", w as u64))),
        };
        let (dot, running, engine_label) = match &snap.engine {
            EngineStatus::Running { version } => (p.green, true, format!("aria2 {version}")),
            EngineStatus::Starting => (p.yellow, false, t!("nav.engine_starting").into_owned()),
            EngineStatus::Failed(e) => (p.red, false, e.clone()),
        };
        let engine = h_flex()
            .id("engine-status")
            .gap(dp(6.))
            .flex_shrink_0()
            .text_size(dp(12.))
            .text_color(theme.muted_foreground)
            .child(status_dot("engine-dot", dot, 7., running))
            .child("aria2")
            .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(engine_label.clone()).build(window, cx));

        // aria2's last reading can linger after the final download finishes.
        let dl_speed = if snap.global.active == 0 { 0 } else { snap.global.dl_speed };
        // "2.51 MB/s" → a large number and a smaller unit.
        let speed = format::speed(dl_speed);
        let (number, unit) = speed.rsplit_once(' ').map(|(n, u)| (n.to_string(), u.to_string())).unwrap_or((speed.clone(), String::new()));

        let limit_label = match (&snap.schedule, limit) {
            (Some(rule), _) => rule.clone(),
            (None, 0) => t!("status.no_limit").into_owned(),
            (None, l) => t!("status.limit", speed = format::speed(l)).into_owned(),
        };
        let limited = limit > 0 || snap.schedule.is_some();
        let limit_button = Button::new("speed-limit")
            .ghost()
            .small()
            .w_full()
            .justify_start()
            .icon(Icon::new(Lucide::Gauge).text_color(if limited { p.yellow_ink } else { theme.muted_foreground }))
            .child(
                div()
                    .flex_1()
                    .truncate()
                    .text_size(dp(13.))
                    .text_color(if limited { p.yellow_ink } else { theme.muted_foreground })
                    .child(limit_label),
            )
            .tooltip(t!("status.limit_tooltip").to_string())
            .dropdown_menu(move |menu, _, _| {
                let mut menu = menu.menu_with_check(t!("status.unlimited").to_string(), limit == 0, Box::new(SetDownloadLimit { bytes: 0 })).separator();
                for (label, kb) in LIMIT_PRESETS {
                    let bytes = kb * 1024;
                    menu = menu.menu_with_check(label, limit == bytes, Box::new(SetDownloadLimit { bytes }));
                }
                menu.separator().menu(t!("status.bandwidth_settings").to_string(), Box::new(OpenBandwidthSettings))
            })
            .pressable("speed-limit");

        div().p(dp(16.)).flex_shrink_0().child(
            v_flex()
                .p(dp(14.))
                .pb(dp(8.))
                .gap(dp(8.))
                .rounded(dp(16.))
                .border_1()
                .border_color(theme.border)
                .bg(theme.background)
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(dp(13.))
                                .text_color(theme.muted_foreground)
                                .child(counts.unwrap_or_default()),
                        )
                        .child(engine),
                )
                .child(
                    h_flex()
                        .items_baseline()
                        .gap(dp(6.))
                        .child(mono(format!("↓ {number}")).text_size(dp(26.)).font_weight(FontWeight::SEMIBOLD))
                        .child(mono(unit).text_size(dp(15.)).text_color(theme.muted_foreground))
                        .when(snap.global.ul_speed > 0, |this| {
                            this.child(div().flex_1()).child(
                                mono(format!("↑ {}", format::speed(snap.global.ul_speed)))
                                    .text_size(dp(13.))
                                    .text_color(theme.muted_foreground),
                            )
                        }),
                )
                .child(div().h(dp(26.)).w_full().child(sparkline(history, p.accent)))
                .child(div().h_px().w_full().bg(p.track))
                .child(limit_button),
        )
        .into_any_element()
    }
}
