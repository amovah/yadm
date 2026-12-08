//! The grouped, virtualized download list with Linear-style rows.

use super::kit::{ROW_H, category_icon, glide, kbd, kbd_on, mono, progress_bar, state_color, state_icon};
use super::root::{AppView, GroupBy, GroupKey, Nav, Row, RowFx, TOOLBAR_HEIGHT};
use crate::actions::{self, *};
use crate::theme::palette;
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _};
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, v_flex};
use crate::ui::kit::{Mirror as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use crate::ui::kit::dp;
use super::kit::PressableExt as _;
use rust_i18n::t;
use yadm_core::{Command, Download, State, format};

gpui_kit::actions!(yadm_list, [GroupByStatus, GroupByCategory, GroupByNone]);

/// Height of a download row: name, progress bar and details.
const ITEM_H: f32 = 84.;

/// The host a download comes from, for the row's details line.
fn host(d: &Download) -> Option<String> {
    let uri = d.uris.first()?;
    let rest = uri.split_once("://").map(|(_, r)| r)?;
    let host = rest.split(['/', '?', '#']).next()?;
    let host = host.rsplit_once('@').map(|(_, h)| h).unwrap_or(host);
    (!host.is_empty()).then(|| host.to_string())
}

impl AppView {
    fn render_header_row(&self, key: GroupKey, count: usize, cx: &mut Context<Self>) -> AnyElement {
        let p = palette(cx);
        let theme = cx.theme();
        let (icon, color, label): (Lucide, Hsla, SharedString) = match key {
            GroupKey::State(s) => (state_icon(s), state_color(s, &p, cx), s.label().into()),
            GroupKey::Category(c) => (category_icon(c), theme.muted_foreground, c.label().into()),
        };
        let collapsed = self.collapsed.contains(&key);
        let id = ElementId::Name(format!("group-{key:?}").into());
        h_flex()
            .id(id)
            .w_full()
            .h(dp(ROW_H))
            .px(dp(24.))
            .gap_2()
            .text_size(dp(14.))
            .bg(theme.list_head)
            .border_b_1()
            .border_color(theme.border)
            .cursor_pointer()
            .child(
                Icon::new(if collapsed { crate::ui::kit::chevron_forward() } else { Lucide::ChevronDown })
                    .xsmall()
                    .text_color(theme.muted_foreground),
            )
            .child(Icon::new(icon).small().text_color(color))
            .child(div().font_weight(FontWeight::MEDIUM).child(label))
            .child(div().text_color(theme.muted_foreground).child(count.to_string()))
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.collapsed.remove(&key) {
                    this.collapsed.insert(key);
                }
                this.rebuild_rows(cx);
                cx.notify();
            }))
            .into_any_element()
    }

    /// `fx` is a brief effect in progress on this row and how far along it is (0..1).
    fn render_item_row(&self, d: &Download, fx: Option<(RowFx, f32)>, cx: &mut Context<Self>) -> AnyElement {
        let p = palette(cx);
        let theme = cx.theme().clone();
        let selected = self.selected.contains(&d.id);
        let is_cursor = self.cursor.as_deref() == Some(d.id.as_str());
        let id = d.id.clone();
        let now = chrono::Utc::now().timestamp_millis();

        // The large value at the end of the first line; a percentage glides.
        let pct = (matches!(d.state, State::Active | State::Paused) && d.total > 0).then(|| d.progress() * 100.);
        let (big, big_color): (String, Hsla) = match d.state {
            State::Active | State::Paused if d.total > 0 => (String::new(), if d.state == State::Active { p.accent_ink } else { p.yellow_ink }),
            State::Active => ("—".into(), p.accent_ink),
            State::Paused => (State::Paused.label().to_string(), p.yellow_ink),
            State::Queued => (d.queue_pos.map(|q| format!("#{}", q + 1)).unwrap_or_default(), theme.muted_foreground),
            State::Completed => (State::Completed.label().to_string(), p.green),
            State::Failed => (State::Failed.label().to_string(), p.red),
            State::Removed => (String::new(), theme.muted_foreground),
        };
        let (bar_value, bar_color) = match d.state {
            State::Completed => (1., p.green),
            State::Failed => (1., p.red),
            s => (d.progress(), state_color(s, &p, cx)),
        };

        // Details: where it comes from and how much, then speed or status.
        let size = match (d.state, d.total) {
            (_, 0) => None,
            (State::Completed, t) => Some(format::bytes(t)),
            (_, t) => Some(t!("detail.progress", done = format::bytes(d.completed), total = format::bytes(t)).into_owned()),
        };
        let left: SharedString = match &d.error {
            Some(e) if d.state == State::Failed => e.clone().into(),
            _ => [host(d), size].into_iter().flatten().collect::<Vec<_>>().join(" · ").into(),
        };
        let right: SharedString = match d.state {
            State::Active if d.note.is_some() => format!("{}…", d.note.as_deref().unwrap_or_default()).into(),
            State::Active => d
                .eta_secs()
                .map(|e| format!("{} · {}", format::speed(d.dl_speed), format::duration(e)))
                .unwrap_or_else(|| format::speed(d.dl_speed))
                .into(),
            State::Paused => t!("list.status.paused").to_string().into(),
            State::Queued => t!("list.status.queued").to_string().into(),
            State::Completed => d.finished_at.map(|f| format::relative(f, now)).unwrap_or_default().into(),
            State::Failed | State::Removed => "".into(),
        };

        v_flex()
            .id(ElementId::Name(format!("row-{}", d.id).into()))
            .relative()
            .w_full()
            .h(dp(ITEM_H))
            .px(dp(24.))
            .justify_center()
            .gap(dp(9.))
            .border_b_1()
            .border_color(theme.table_row_border)
            .cursor_default()
            .when(selected || is_cursor, |this| this.bg(p.accent_soft))
            .when(!selected && !is_cursor, |this| this.hover(|this| this.bg(theme.list_hover)))
            .when(selected || is_cursor, |this| {
                // Rail along the edge where lines start.
                let rail = div().absolute().top_0().bottom_0().w(dp(3.)).bg(p.accent);
                this.child(if crate::ui::kit::rtl() { rail.right_0() } else { rail.left_0() })
            })
            .map(|this| match fx {
                // A new download drops into place while fading in.
                Some((RowFx::Enter, t)) => {
                    let e = 1. - (1. - t).powi(3);
                    this.opacity(e).top(dp(-12. * (1. - e)))
                }
                // A finished or failed one glows in its state color, then fades back.
                Some((kind @ (RowFx::Completed | RowFx::Failed), t)) => {
                    let color = if kind == RowFx::Completed { p.green } else { p.red };
                    let glow = if t < 0.2 { 1. } else { 1. - (t - 0.2) / 0.8 };
                    this.child(div().absolute().inset_0().bg(color.opacity(0.2 * glow * glow)))
                }
                None => this,
            })
            .child(
                h_flex()
                    .gap(dp(12.))
                    .child(div().flex_1().min_w_0().truncate().text_size(dp(15.)).font_weight(FontWeight::SEMIBOLD).child(d.name.clone()))
                    .child({
                        // Numbers (33%, #2) in the mono font; words (Completed) in the interface font.
                        let el = div()
                            .flex_shrink_0()
                            .when(pct.is_some() || big.starts_with('#'), |this| this.font_family(crate::fonts::MONO))
                            .text_size(dp(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(big_color);
                        match pct {
                            Some(pct) => el
                                .with_spring(ElementId::Name(format!("pct-{}", d.id).into()), glide(pct, 0.05), |el, v| el.child(format!("{:.0}%", v.clamp(0., 100.))))
                                .into_any_element(),
                            None => el.child(big).into_any_element(),
                        }
                    }),
            )
            .child(progress_bar(ElementId::Name(format!("bar-{}", d.id).into()), bar_value, bar_color, 10., d.state == State::Active, cx))
            .child(
                h_flex()
                    .gap(dp(14.))
                    .text_size(dp(13.))
                    .text_color(theme.muted_foreground)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .when(d.state == State::Failed, |this| this.text_color(p.red))
                            .child(left),
                    )
                    .child(mono(right).flex_shrink_0()),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                    this.focus.focus(window, cx);
                    if ev.modifiers.platform {
                        if !this.selected.remove(&id) {
                            this.selected.insert(id.clone());
                        }
                    } else if ev.modifiers.shift {
                        let anchor = this.cursor.clone().and_then(|c| this.order.iter().position(|o| *o == c));
                        let target = this.order.iter().position(|o| *o == id);
                        if let (Some(a), Some(b)) = (anchor, target) {
                            let (lo, hi) = (a.min(b), a.max(b));
                            this.selected.extend(this.order[lo..=hi].iter().cloned());
                        }
                    } else {
                        this.selected.clear();
                        this.detail_open = true;
                    }
                    this.cursor = Some(id.clone());
                    cx.notify();
                }),
            )
            .on_mouse_down(MouseButton::Right, {
                let id = d.id.clone();
                cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                    // The context menu acts on the row under the pointer; keep a
                    // multi-selection only when the row is part of it.
                    this.focus.focus(window, cx);
                    if !this.selected.contains(&id) {
                        this.selected.clear();
                    }
                    this.cursor = Some(id.clone());
                    cx.notify();
                })
            })
            .context_menu({
                let d = d.clone();
                move |menu, _, _| {
                    let menu = match d.state {
                        State::Active | State::Queued => menu.menu_with_icon(t!("list.action.pause").to_string(), Lucide::Pause, Box::new(PauseResume)),
                        State::Paused => menu.menu_with_icon(t!("list.action.resume").to_string(), Lucide::Play, Box::new(PauseResume)),
                        State::Failed => menu.menu_with_icon(t!("list.action.retry").to_string(), Lucide::RotateCw, Box::new(RetrySelected)),
                        _ => menu,
                    };
                    menu.when(d.state == State::Completed, |m| m.menu_with_icon(t!("list.action.open").to_string(), Lucide::ExternalLink, Box::new(OpenSelected)))
                        .menu_with_icon(t!("list.action.open_details").to_string(), Lucide::PanelRight, Box::new(OpenDetails))
                        .menu_with_icon(crate::platform::reveal_label(), Lucide::FolderOpen, Box::new(RevealSelected))
                        .menu_with_icon(t!("list.action.copy_url").to_string(), Lucide::Link, Box::new(CopySourceUrl))
                        .when(d.state == State::Queued, |m| {
                            m.separator()
                                .menu_with_icon(t!("list.action.move_up").to_string(), Lucide::ArrowUp, Box::new(MoveUp))
                                .menu_with_icon(t!("list.action.move_down").to_string(), Lucide::ArrowDown, Box::new(MoveDown))
                        })
                        .separator()
                        // Unfinished downloads have one way out: cancel, which also
                        // clears the partial files. Finished ones keep or drop the file.
                        .when(d.state != State::Completed, |m| {
                            m.menu_with_icon(t!("list.action.cancel").to_string(), Lucide::CircleX, Box::new(RemoveSelected))
                        })
                        .when(d.state == State::Completed, |m| {
                            m.menu_with_icon(t!("list.action.remove_from_list").to_string(), Lucide::ListX, Box::new(RemoveSelected))
                                .menu_with_icon(
                                    if d.files.len() > 1 { t!("list.action.delete_files") } else { t!("list.action.delete_file") }.to_string(),
                                    Lucide::Trash,
                                    Box::new(RemoveSelectedWithFiles),
                                )
                        })
                }
            })
            .into_any_element()
    }

    fn render_row(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let snap = self.store.read(cx).snapshot().clone();
        match self.rows.get(ix) {
            Some(Row::Header { key, count }) => self.render_header_row(*key, *count, cx),
            Some(Row::Item(idx)) => match snap.downloads.get(*idx) {
                Some(d) => {
                    let fx = self.row_fx_progress(&d.id, window, cx);
                    self.render_item_row(d, fx, cx)
                }
                None => div().h(dp(ITEM_H)).into_any_element(),
            },
            None => div().into_any_element(),
        }
    }

    fn render_toolbar(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let total = self.order.len();
        let group_label = match self.group_by {
            GroupBy::Status => t!("list.group.status"),
            GroupBy::Category => t!("list.group.category"),
            GroupBy::None => t!("list.group.none"),
        }
        .to_string();
        let group_by = self.group_by;
        h_flex()
            .h(dp(TOOLBAR_HEIGHT))
            .flex_shrink_0()
            .px(dp(24.))
            .gap_2()
            .border_b_1()
            .border_color(theme.border)
            .child(
                // The title keeps its width; the search field gives way first.
                h_flex()
                    .flex_shrink_0()
                    .items_baseline()
                    .gap(dp(10.))
                    .child(div().text_size(dp(22.)).font_weight(FontWeight::BOLD).child(self.nav.title()))
                    .child(mono(total.to_string()).text_size(dp(18.)).text_color(theme.muted_foreground)),
            )
            .child(div().flex_1())
            .child(
                div().flex_1().min_w(dp(120.)).max_w(dp(240.)).child(
                    Input::new(&self.search)
                        .prefix(Icon::new(Lucide::Search).xsmall().text_color(theme.muted_foreground))
                        .cleanable(true),
                ),
            )
            .child(
                Button::new("group-by")
                    .ghost()
                    .icon(Icon::new(Lucide::Layers))
                    .label(group_label)
                    .dropdown_menu(move |menu, _, _| {
                        menu.menu_with_check(t!("list.group.status").to_string(), group_by == GroupBy::Status, Box::new(GroupByStatus))
                            .menu_with_check(t!("list.group.category").to_string(), group_by == GroupBy::Category, Box::new(GroupByCategory))
                            .menu_with_check(t!("list.group.none").to_string(), group_by == GroupBy::None, Box::new(GroupByNone))
                    }).pressable("group-by"),
            )
            .child(
                Button::new("pause-all")
                    .ghost()
                    .icon(Icon::new(Lucide::Pause))
                    .tooltip(format!("{}  {}", t!("list.pause_all"), crate::platform::shortcut("⌥⌘P")))
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(PauseAll), cx)).pressable("pause-all"),
            )
            .child(
                Button::new("resume-all")
                    .ghost()
                    .icon(Icon::new(Lucide::Play))
                    .tooltip(format!("{}  {}", t!("list.resume_all"), crate::platform::shortcut("⌥⌘R")))
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(ResumeAll), cx)).pressable("resume-all"),
            )
            .child(
                Button::new("clear-finished")
                    .ghost()
                    .icon(Icon::new(Lucide::ListX))
                    .tooltip(t!("list.clear_completed").to_string())
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(ClearFinished), cx)).pressable("clear-finished"),
            )
            .into_any_element()
    }

    fn render_empty(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let filtered = !self.query.is_empty() || self.nav != Nav::All;
        v_flex()
            .flex_1()
            .items_center()
            .justify_center()
            .gap(dp(16.))
            .child(
                div()
                    .size(dp(64.))
                    .rounded(dp(16.))
                    .border_1()
                    .border_color(theme.border)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(Icon::new(Lucide::ArrowDownToLine).large().text_color(theme.muted_foreground)),
            )
            .child(div().text_size(dp(20.)).font_weight(FontWeight::BOLD).child(if filtered { t!("list.empty.filtered") } else { t!("list.empty.none") }.to_string()))
            .child(
                h_flex()
                    .gap_1()
                    .text_color(theme.muted_foreground)
                    .children(with_keys(
                        &t!("list.empty.hint"),
                        &[("%{paste}", &crate::platform::shortcut("⌘V")), ("%{new}", &crate::platform::shortcut("⌘N"))],
                        cx,
                    )),
            )
            .when(!filtered, |this| {
                this.child(
                    Button::new("empty-add")
                        .primary()
                        .large()
                        
                        .child(h_flex().gap_1p5().child(t!("list.empty.new_download").to_string()).child(kbd_on(&crate::platform::shortcut("⌘N"), theme.primary_foreground)))
                        .on_click(cx.listener(|this, _, window, cx| this.new_download(window, cx))).pressable("empty-add"),
                )
            })
            .into_any_element()
    }

    fn render_bulk_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.selected.len() < 2 {
            return None;
        }
        let theme = cx.theme();
        let ids: Vec<String> = self.selected.iter().cloned().collect();
        let (pause_ids, resume_ids) = (ids.clone(), ids.clone());
        Some(
            div().absolute().bottom_4().left_0().right_0().flex().justify_center().child(
                h_flex()
                    .id("bulk-bar")
                    // Keep presses from reaching the row underneath, whose
                    // mouse-down clears the selection (and so this bar).
                    .occlude()
                    .gap_1()
                    .p_1()
                    .ps(rems(0.75))
                    .rounded(dp(12.))
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.popover)
                    .shadow_lg()
                    .child(div().pe(rems(0.5)).text_sm().child(yadm_core::i18n::tn("list.bulk.selected", ids.len() as u64)))
                    .child(Button::new("bulk-pause").ghost().icon(Icon::new(Lucide::Pause)).label(t!("list.action.pause").to_string()).on_click(cx.listener(
                        move |this, _, _, cx| this.store.read(cx).send(Command::Pause(pause_ids.clone())),
                    )).pressable("bulk-pause"))
                    .child(Button::new("bulk-resume").ghost().icon(Icon::new(Lucide::Play)).label(t!("list.action.resume").to_string()).on_click(cx.listener(
                        move |this, _, _, cx| this.store.read(cx).send(Command::Resume(resume_ids.clone())),
                    )).pressable("bulk-resume"))
                    .child(Button::new("bulk-remove").ghost().icon(Icon::new(Lucide::Trash)).label(t!("list.bulk.remove").to_string()).on_click(cx.listener(
                        move |this, _, window, cx| this.confirm_remove(ids.clone(), false, window, cx),
                    )).pressable("bulk-remove"))
                    .child(div().w_px().h(dp(16.)).bg(theme.border))
                    .child(Button::new("bulk-clear").ghost().icon(Icon::new(Lucide::X)).tooltip(format!("{}  Esc", t!("list.bulk.clear"))).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.selected.clear();
                            cx.notify();
                        },
                    )).pressable("bulk-clear")),
            )
            .into_any_element(),
        )
    }

    pub(super) fn render_list(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> Div {
        let toolbar = self.render_toolbar(cx);
        let body: AnyElement = if self.rows.is_empty() {
            self.render_empty(cx)
        } else {
            list(self.list_state.clone(), cx.processor(Self::render_row)).flex_1().into_any_element()
        };
        // The list's key context wraps only the rows, not the toolbar: the search
        // input lives there and must receive single-key shortcuts as text.
        v_flex()
            .size_full()
            .relative()
            .on_action(cx.listener(|this, _: &GroupByStatus, _, cx| this.set_group(GroupBy::Status, cx)))
            .on_action(cx.listener(|this, _: &GroupByCategory, _, cx| this.set_group(GroupBy::Category, cx)))
            .on_action(cx.listener(|this, _: &GroupByNone, _, cx| this.set_group(GroupBy::None, cx)))
            .child(toolbar)
            .child(
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .key_context(actions::LIST_CONTEXT)
                    .track_focus(&self.focus)
                    .child(body),
            )
            .children(self.render_bulk_bar(cx))
    }

    fn set_group(&mut self, g: GroupBy, cx: &mut Context<Self>) {
        self.group_by = g;
        self.collapsed.clear();
        self.rebuild_rows(cx);
        cx.notify();
    }
}

/// Splits a translated sentence at its key placeholders (`%{paste}`…) and
/// draws each key as a shortcut pill, so every language can put them where
/// its word order needs them.
fn with_keys(template: &str, keys: &[(&str, &str)], cx: &App) -> Vec<AnyElement> {
    let mut out = vec![];
    let mut rest = template;
    loop {
        let next = keys.iter().filter_map(|(ph, k)| rest.find(ph).map(|at| (at, *ph, *k))).min_by_key(|(at, _, _)| *at);
        let Some((at, ph, key)) = next else { break };
        let text = rest[..at].trim();
        if !text.is_empty() {
            out.push(div().child(text.to_string()).into_any_element());
        }
        out.push(kbd(key, cx).into_any_element());
        rest = &rest[at + ph.len()..];
    }
    let text = rest.trim();
    if !text.is_empty() {
        out.push(div().child(text.to_string()).into_any_element());
    }
    out
}
