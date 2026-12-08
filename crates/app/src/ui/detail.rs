//! Right-hand detail panel: large progress, stats, the piece map, actions
//! and properties of the download under the cursor.

use super::kit::{category_icon, glide, mono, progress_bar, property, section_label, stat_tile, state_color, status_dot};
use super::root::AppView;
use crate::actions::*;
use crate::theme::palette;
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::DropdownMenu as _;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, v_flex};
use crate::ui::kit::{Mirror as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use crate::ui::kit::dp;
use super::kit::PressableExt as _;
use rust_i18n::t;
use yadm_core::{Category, Command, Details, Download, DownloadKind, State, format};

gpui_kit::actions!(yadm_detail, [LimitNone, Limit256K, Limit1M, Limit5M]);

fn ts(ms: i64) -> String {
    use chrono::Datelike as _;
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|d| {
            let d = d.with_timezone(&chrono::Local);
            let month = t!(format!("format.month.{}", d.month()));
            t!("detail.timestamp", month = month, day = d.day(), year = d.year(), time = d.format("%H:%M")).into_owned()
        })
        .unwrap_or_default()
}

impl AppView {
    fn set_limit(&mut self, limit: Option<u64>, cx: &mut Context<Self>) {
        if let Some(id) = self.cursor.clone() {
            self.store.read(cx).send(Command::SetSpeedLimit { id, limit });
        }
    }

    fn render_files(&self, d: &Download, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let multi = d.files.len() > 1 && d.state.is_live();
        v_flex()
            .gap_1()
            .children(d.files.iter().map(|f| {
                let name = std::path::Path::new(&f.path)
                    .strip_prefix(&d.dir)
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|_| f.path.clone());
                let pct = if f.length > 0 { f.completed as f32 / f.length as f32 } else { 0. };
                let (id, index, selected) = (d.id.clone(), f.index, f.selected);
                let all: Vec<(u64, bool)> = d.files.iter().map(|f| (f.index, f.selected)).collect();
                v_flex()
                    .id(ElementId::Name(format!("file-{}-{}", d.id, f.index).into()))
                    .gap_1()
                    .py_1()
                    .child(
                        h_flex()
                            .gap_2()
                            .when(multi, |this| {
                                this.child(
                                    gpui_kit::component::checkbox::Checkbox::new(ElementId::Name(format!("sel-{}-{}", id, index).into()))
                                        .checked(selected)
                                        .on_change(cx.listener(move |this, checked: &bool, _, cx| {
                                            let indexes: Vec<u64> = all
                                                .iter()
                                                .filter(|(i, s)| if *i == index { *checked } else { *s })
                                                .map(|(i, _)| *i)
                                                .collect();
                                            if !indexes.is_empty() {
                                                this.store.read(cx).send(Command::SelectFiles { id: id.clone(), indexes });
                                            }
                                        })),
                                )
                            })
                            .child(div().flex_1().truncate().text_xs().child(if name.is_empty() { t!("detail.pending").into_owned() } else { name }))
                            .child(div().text_xs().text_color(theme.muted_foreground).child(format::bytes(f.length))),
                    )
                    .child(progress_bar(ElementId::Name(format!("file-bar-{}-{}", d.id, f.index).into()), pct, theme.progress_bar, 4., false, cx))
            }))
            .into_any_element()
    }

    pub(super) fn render_detail(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let p = palette(cx);
        let store = self.store.read(cx);
        let Some(d) = self.cursor.as_ref().and_then(|id| store.download(id)).cloned() else {
            return div().into_any_element();
        };
        let details = store.details(&d.id).cloned();
        let torrent = matches!(d.kind, DownloadKind::Torrent | DownloadKind::Magnet);
        let color = state_color(d.state, &p, cx);

        // File-type tile, name, and where it comes from.
        let ext = std::path::Path::new(&d.name)
            .extension()
            .map(|e| e.to_string_lossy().to_uppercase())
            .filter(|e| e.len() <= 4)
            .unwrap_or_else(|| d.category.label().chars().take(3).collect::<String>().to_uppercase());
        let source = [d.uris.first().and_then(|u| u.split_once("://")).and_then(|(_, r)| r.split('/').next()).map(str::to_string), Some(d.category.label().to_string())]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");
        let header = h_flex()
            .gap(dp(16.))
            .items_start()
            .child(
                div()
                    .size(dp(56.))
                    .flex_shrink_0()
                    .rounded(dp(14.))
                    .bg(p.accent_soft)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(mono(ext).text_size(dp(13.)).font_weight(FontWeight::SEMIBOLD).text_color(p.accent_ink)),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(dp(4.))
                    .child(div().text_size(dp(19.)).font_weight(FontWeight::BOLD).line_height(rems(1.3)).child(d.name.clone()))
                    .child(div().text_size(dp(14.)).text_color(theme.muted_foreground).child(source)),
            )
            .child(
                Button::new("detail-close")
                    .ghost()
                    .small()
                    .icon(Icon::new(Lucide::X))
                    .tooltip(format!("{}  Esc", t!("detail.close")))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.detail_open = false;
                        cx.notify();
                    }))
                    .pressable("detail-close"),
            );

        // Large percentage and bar while unfinished; otherwise the state.
        let progress = if d.total > 0 && d.state != State::Completed {
            let pct = d.progress() * 100.;
            let left = (d.state == State::Active).then(|| d.eta_secs().map(|e| t!("detail.left", time = format::duration(e)).into_owned())).flatten();
            v_flex()
                .gap(dp(12.))
                .child(
                    h_flex()
                        .items_baseline()
                        .gap(dp(2.))
                        .child(
                            div()
                                .font_family(crate::fonts::MONO)
                                .text_size(dp(56.))
                                .line_height(dp(56.))
                                .font_weight(FontWeight::SEMIBOLD)
                                // Keyed by download, so moving the cursor shows the new value at once.
                                .with_spring(ElementId::Name(format!("detail-pct-{}", d.id).into()), glide(pct, 0.05), |el, v| el.child(format!("{:.0}", v.clamp(0., 100.).floor()))),
                        )
                        .child(mono("%").text_size(dp(28.)).text_color(theme.muted_foreground))
                        .child(div().flex_1())
                        .child(div().text_size(dp(15.)).text_color(if d.state == State::Active { theme.muted_foreground } else { color }).child(left.unwrap_or_else(|| d.state.label().to_string()))),
                )
                .child(progress_bar(ElementId::Name(format!("detail-bar-{}", d.id).into()), d.progress(), color, 16., d.state == State::Active, cx))
        } else {
            h_flex().gap(dp(8.)).child(status_dot("detail-state", color, 10., false)).child(div().text_size(dp(16.)).font_weight(FontWeight::SEMIBOLD).text_color(color).child(d.state.label().to_string()))
        };

        // Speed, size, connections and limit as tiles while it can still run.
        let limit_label = d.speed_limit.map(format::speed).unwrap_or_else(|| t!("detail.unlimited").into_owned());
        // Reads like the other tile values; the chevron says it's a menu.
        let limit_menu = Button::new("detail-limit")
            .ghost()
            .compact()
            .px_0()
            .child(
                h_flex()
                    .gap(dp(6.))
                    .child(mono(limit_label.clone()).text_size(dp(18.)).font_weight(FontWeight::SEMIBOLD))
                    .child(Icon::new(Lucide::ChevronDown).small().text_color(theme.muted_foreground)),
            )
            .dropdown_menu(|menu, _, _| {
                menu.menu(t!("detail.unlimited").to_string(), Box::new(LimitNone))
                    .menu("256 KB/s", Box::new(Limit256K))
                    .menu("1 MB/s", Box::new(Limit1M))
                    .menu("5 MB/s", Box::new(Limit5M))
            })
            .pressable("detail-limit");
        let stats = d.state.is_live().then(|| {
            let speed = if torrent { format!("↓ {}  ↑ {}", format::speed(d.dl_speed), format::speed(d.ul_speed)) } else { format::speed(d.dl_speed) };
            // The total in small type, so "949 MB / 3.08 GB" fits on one line.
            let downloaded = h_flex()
                .items_baseline()
                .gap(dp(4.))
                .child(format::bytes(d.completed))
                .when(d.total > 0, |this| {
                    this.child(div().text_size(dp(13.)).font_weight(FontWeight::NORMAL).text_color(theme.muted_foreground).child(format!("/ {}", format::bytes(d.total))))
                });
            let third = if d.kind == DownloadKind::Video {
                let q = d.video.as_ref().map(|v| v.quality_label.clone()).filter(|q| !q.is_empty()).unwrap_or_else(|| "—".into());
                stat_tile(t!("detail.quality").to_string(), q, cx)
            } else if torrent {
                let peers = match d.seeders {
                    Some(s) => yadm_core::i18n::tn("detail.seeders", s).replace("%{connections}", &d.connections.to_string()),
                    None => d.connections.to_string(),
                };
                stat_tile(t!("detail.peers").to_string(), peers, cx)
            } else {
                let conns = match details.as_ref().and_then(|x| x.max_connections) {
                    Some(max) => t!("detail.of", n = d.connections, max = max).into_owned(),
                    None => d.connections.to_string(),
                };
                stat_tile(t!("detail.connections").to_string(), conns, cx)
            };
            let tile_row = |a: Div, b: Div| h_flex().items_stretch().gap(dp(10.)).child(a.flex_1().flex_basis(px(0.))).child(b.flex_1().flex_basis(px(0.)));
            v_flex()
                .gap(dp(10.))
                .child(tile_row(stat_tile(t!("detail.speed").to_string(), speed, cx), stat_tile(t!("detail.downloaded").to_string(), downloaded, cx)))
                .child(tile_row(third, stat_tile(t!("detail.speed_limit").to_string(), limit_menu, cx)))
        });

        let pieces = details
            .as_ref()
            .filter(|x| d.state.is_live() && d.kind != DownloadKind::Video && x.num_pieces > 1 && !x.bitfield.is_empty())
            .map(|x| self.render_pieces(x, &d, cx));

        // Main action and "Show in folder", then quieter icon actions.
        let primary: Option<(SharedString, Lucide, Box<dyn Action>)> = match d.state {
            State::Active | State::Queued => Some((t!("list.action.pause").to_string().into(), Lucide::Pause, Box::new(PauseResume))),
            State::Paused => Some((t!("list.action.resume").to_string().into(), Lucide::Play, Box::new(PauseResume))),
            State::Failed => Some((t!("list.action.retry").to_string().into(), Lucide::RotateCw, Box::new(RetrySelected))),
            State::Completed => Some((t!("list.action.open").to_string().into(), Lucide::ExternalLink, Box::new(OpenSelected))),
            State::Removed => None,
        };
        let actions = h_flex()
            .gap(dp(10.))
            .when_some(primary, |this, (label, icon, action)| {
                this.child(
                    Button::new("detail-primary")
                        .primary()
                        .large()
                        .flex_1()
                        .icon(Icon::new(icon))
                        .label(label)
                        .on_click(move |_, window, cx| window.dispatch_action(action.boxed_clone(), cx))
                        .pressable("detail-primary"),
                )
            })
            .child(
                Button::new("detail-reveal")
                    .outline()
                    .large()
                    .flex_1()
                    .icon(Icon::new(Lucide::FolderOpen))
                    .label(crate::platform::reveal_label())
                    .tooltip(crate::platform::shortcut("⌘O"))
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(RevealSelected), cx))
                    .pressable("detail-reveal"),
            )
            .child(
                Button::new("detail-copy")
                    .ghost()
                    .large()
                    .icon(Icon::new(Lucide::Link))
                    .tooltip(t!("list.action.copy_url").to_string())
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(CopySourceUrl), cx))
                    .pressable("detail-copy"),
            )
            .child(
                Button::new("detail-remove")
                    .ghost()
                    .large()
                    .icon(Icon::new(if d.state == State::Completed { Lucide::ListX } else { Lucide::CircleX }))
                    .tooltip(if d.state == State::Completed { t!("list.action.remove_from_list") } else { t!("list.action.cancel") }.to_string())
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(RemoveSelected), cx))
                    .pressable("detail-remove"),
            );

        let category = d.category;
        let cat_id = d.id.clone();
        let props = v_flex()
            .child(div().pb(dp(8.)).child(section_label(t!("detail.properties").to_string(), cx)))
            .when_some(d.uris.first().cloned(), |this, u| {
                this.child(property(t!("detail.source").to_string(), div().w_full().min_w_0().text_color(theme.muted_foreground).child(u), cx))
            })
            .child(property(
                t!("detail.location").to_string(),
                div()
                    .id("detail-location")
                    .cursor_pointer()
                    .text_color(theme.link)
                    .child(d.dir.clone())
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(RevealSelected), cx)),
                cx,
            ))
            .when(!d.state.is_live(), |this| {
                this.child(property(t!("detail.size").to_string(), if d.total > 0 { format::bytes(d.total) } else { t!("detail.unknown").into_owned() }, cx))
            })
            .when(d.uploaded > 0, |this| this.child(property(t!("detail.uploaded").to_string(), format::bytes(d.uploaded), cx)))
            .child(property(
                t!("detail.category").to_string(),
                Button::new("detail-category")
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(category_icon(category)))
                    .label(category.label())
                    .dropdown_menu(move |menu, _, _| {
                        let mut menu = menu;
                        for c in Category::ALL {
                            menu = menu.menu_with_check(c.label(), c == category, Box::new(SetCategoryAction { id: cat_id.clone(), category: c.as_str().into() }));
                        }
                        menu
                    })
                    .pressable("detail-category"),
                cx,
            ))
            .child(property(t!("detail.added").to_string(), ts(d.added_at), cx))
            .when_some(d.finished_at, |this, f| this.child(property(t!("detail.finished").to_string(), ts(f), cx)))
            .when_some(d.error.clone(), |this, e| {
                this.child(
                    div()
                        .mt_2()
                        .p(dp(12.))
                        .rounded(dp(10.))
                        .border_1()
                        .border_color(p.red.opacity(0.3))
                        .bg(p.red.opacity(0.08))
                        .text_size(dp(14.))
                        .text_color(p.red)
                        .child(e),
                )
            });

        // Only multi-file torrents need a file list (to pick what to download).
        let files = (torrent && d.files.len() > 1).then(|| v_flex().gap_2().child(section_label(t!("detail.files").to_string(), cx)).child(self.render_files(&d, cx)));

        v_flex()
            .w(dp(DETAIL_W))
            .h_full()
            .flex_shrink_0()
            .border_s_1()
            .border_color(theme.border)
            .bg(theme.background)
            .on_action(cx.listener(|this, _: &LimitNone, _, cx| this.set_limit(None, cx)))
            .on_action(cx.listener(|this, _: &Limit256K, _, cx| this.set_limit(Some(256 * 1024), cx)))
            .on_action(cx.listener(|this, _: &Limit1M, _, cx| this.set_limit(Some(1024 * 1024), cx)))
            .on_action(cx.listener(|this, _: &Limit5M, _, cx| this.set_limit(Some(5 * 1024 * 1024), cx)))
            .on_action(cx.listener(|this, a: &SetCategoryAction, _, cx| {
                this.store.read(cx).send(Command::SetCategory { id: a.id.clone(), category: Category::parse(&a.category) });
            }))
            .child(
                v_flex()
                    .id("detail-scroll")
                    .flex_1()
                    .overflow_y_scroll()
                    .p(dp(28.))
                    .gap(dp(22.))
                    .child(header)
                    .child(progress)
                    .children(stats)
                    .children(pieces)
                    .child(actions)
                    .child(props)
                    .children(files),
            )
            .into_any_element()
    }

    /// The piece map: up to 192 cells, each summarizing a run of pieces, with
    /// the cells being fetched right now breathing.
    fn render_pieces(&self, x: &Details, d: &Download, cx: &mut Context<Self>) -> AnyElement {
        let p = palette(cx);
        let theme = cx.theme().clone();
        let n = x.num_pieces;
        let cells = n.min(PIECE_CELLS);
        // Per cell: fraction of its pieces done.
        let filled: Vec<f32> = (0..cells)
            .map(|c| {
                let (start, end) = (c * n / cells, ((c + 1) * n / cells).max(c * n / cells + 1));
                let done = (start..end).filter(|i| x.has_piece(*i)).count();
                done as f32 / (end - start) as f32
            })
            .collect();
        // Cells being fetched: partly done ones first, then where a done run
        // meets a missing cell, as many as there are connections.
        let mut active: Vec<usize> = vec![];
        if d.state == State::Active {
            let want = (d.connections as usize).clamp(1, 16);
            active.extend((0..filled.len()).filter(|&i| filled[i] > 0. && filled[i] < 1.).take(want));
            for i in 0..filled.len() {
                if active.len() >= want {
                    break;
                }
                let starts_gap = filled[i] == 0. && (i == 0 || filled[i - 1] >= 1.);
                if starts_gap && !active.contains(&i) {
                    active.push(i);
                }
            }
        }
        let cell = |i: usize, f: f32| {
            let color = if active.contains(&i) {
                p.accent_light
            } else if f >= 1. {
                p.accent
            } else if f > 0. {
                p.accent.opacity(0.45)
            } else {
                p.track
            };
            let el = div().size(dp(13.)).rounded(dp(3.)).bg(color);
            if active.contains(&i) {
                el.with_animation(
                    ElementId::Name(format!("piece-{i}").into()),
                    Animation::new(std::time::Duration::from_millis(1100)).repeat_synced().with_easing(pulsating_between(0.35, 1.)).with_max_fps(30.),
                    |el, t| el.opacity(t),
                )
                .into_any_element()
            } else {
                el.into_any_element()
            }
        };
        let legend = |color: Hsla, label: String| h_flex().gap(dp(6.)).child(div().size(dp(10.)).rounded(dp(2.)).bg(color)).child(label);
        v_flex()
            .gap(dp(10.))
            .child(
                h_flex()
                    .text_size(dp(14.))
                    .child(div().flex_1().font_weight(FontWeight::SEMIBOLD).child(t!("detail.pieces").to_string()))
                    .child(mono(t!("detail.of", n = x.bitfield.iter().map(|b| b.count_ones() as u64).sum::<u64>().min(n), max = n).into_owned()).text_size(dp(13.)).text_color(theme.muted_foreground)),
            )
            .child(h_flex().flex_wrap().gap(dp(3.)).children(filled.iter().enumerate().map(|(i, f)| cell(i, *f))))
            .child(
                h_flex()
                    .gap(dp(16.))
                    .text_size(dp(13.))
                    .text_color(theme.muted_foreground)
                    .child(legend(p.accent, t!("detail.pieces_done").into_owned()))
                    .when(d.state == State::Active, |this| this.child(legend(p.accent_light, t!("detail.pieces_active").into_owned())))
                    .child(legend(p.track, t!("detail.pieces_missing").into_owned())),
            )
            .into_any_element()
    }
}

/// Width of the detail panel in design pixels.
pub const DETAIL_W: f32 = 440.;

/// Most cells in the piece map (24 per row).
const PIECE_CELLS: u64 = 192;

/// Sets a download's category from the detail panel menu.
#[derive(Clone, PartialEq, Debug, serde::Deserialize, schemars::JsonSchema, Action)]
#[action(namespace = yadm_detail)]
pub struct SetCategoryAction {
    pub id: String,
    pub category: String,
}
