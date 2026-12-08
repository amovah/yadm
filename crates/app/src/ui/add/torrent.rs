//! The page for a torrent, magnet or metalink.

use super::{AddDownload, PickSeedRatio};
use crate::store::AppStore;
use crate::ui::kit::{PressableExt as _, dp, muted_text};
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::menu::DropdownMenu as _;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, v_flex};
use crate::ui::kit::h_flex;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rust_i18n::t;
use yadm_core::i18n::tn;
use yadm_core::{AddRequest, Category, format, name_from_uri};

/// Seed ratios offered, in hundredths.
const RATIOS: [u32; 4] = [50, 100, 200, 300];

impl AddDownload {
    fn pick_files(&mut self, f: impl Fn(&str) -> bool, cx: &mut Context<Self>) {
        if let Some(info) = self.torrent.as_ref().and_then(|t| t.info.as_ref()) {
            self.picked = info.files.iter().map(|file| f(&file.path)).collect();
        }
        cx.notify();
    }

    pub(super) fn render_torrent(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let magnet = self.links.first().filter(|l| l.starts_with("magnet:")).cloned();
        let info = self.torrent.as_ref().and_then(|t| t.info.as_ref());
        let name = match (&self.torrent, &magnet) {
            (Some(t), _) => t.name.clone(),
            (None, Some(m)) => name_from_uri(m),
            _ => String::new(),
        };
        let subtitle = match (info, &self.torrent, &magnet) {
            (Some(i), _, _) => {
                tn("add.torrent.files_size", i.files.len() as u64).replace("%{size}", &format::bytes(i.total()))
            }
            (None, Some(t), _) if t.metalink => t!("add.torrent.metalink_note").into_owned(),
            (None, Some(_), _) => t!("add.torrent.unreadable_note").into_owned(),
            _ => t!("add.torrent.magnet_note").into_owned(),
        };

        let header = h_flex()
            .gap_3()
            .child(
                div()
                    .size(dp(40.))
                    .flex_none()
                    .rounded(dp(8.))
                    .bg(theme.success.opacity(0.15))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(Icon::new(Lucide::Magnet).text_color(theme.success)),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_size(dp(15.)).font_weight(FontWeight::MEDIUM).truncate().child(name))
                    .child(muted_text(subtitle, cx)),
            );

        let files = info.filter(|i| i.files.len() > 1).map(|info| {
            let picked: u64 = info.files.iter().zip(&self.picked).filter(|(_, p)| **p).map(|(f, _)| f.length).sum();
            let count = self.picked.iter().filter(|p| **p).count();
            let has_video = info.files.iter().any(|f| Category::from_name(&f.path) == Category::Video);
            let rows = info.files.iter().enumerate().map(|(i, f)| {
                let checked = self.picked.get(i).copied().unwrap_or(false);
                h_flex()
                    .id(SharedString::from(format!("tfile-{i}")))
                    .gap_2()
                    .h(dp(30.))
                    .px_3()
                    .border_t_1()
                    .border_color(theme.border)
                    .child(
                        Checkbox::new(SharedString::from(format!("tfile-check-{i}")))
                            .checked(checked)
                            .label(f.path.clone())
                            .flex_1()
                            .min_w_0()
                            .on_click(cx.listener(move |this, v: &bool, _, cx| {
                                if let Some(p) = this.picked.get_mut(i) {
                                    *p = *v;
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(dp(15.))
                            .text_color(if checked { theme.muted_foreground } else { theme.muted_foreground.opacity(0.6) })
                            .child(format::bytes(f.length)),
                    )
            });
            v_flex()
                .gap_2()
                .child(
                    h_flex()
                        .gap_1()
                        .child(muted_text(
                            tn("add.torrent.picked", info.files.len() as u64)
                                .replace("%{count}", &count.to_string())
                                .replace("%{size}", &format::bytes(picked)),
                            cx,
                        ))
                        .child(div().flex_1())
                        .when(has_video, |this| {
                            this.child(
                                Button::new("files-video")
                                    .xsmall()
                                    .ghost()
                                    .label(t!("add.torrent.pick_video").to_string())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.pick_files(|p| Category::from_name(p) == Category::Video, cx)
                                    }))
                                    .pressable("files-video"),
                            )
                        })
                        .child(
                            Button::new("files-all")
                                .xsmall()
                                .ghost()
                                .label(t!("add.torrent.pick_all").to_string())
                                .on_click(cx.listener(|this, _, _, cx| this.pick_files(|_| true, cx)))
                                .pressable("files-all"),
                        )
                        .child(
                            Button::new("files-none")
                                .xsmall()
                                .ghost()
                                .label(t!("add.torrent.pick_none").to_string())
                                .on_click(cx.listener(|this, _, _, cx| this.pick_files(|_| false, cx)))
                                .pressable("files-none"),
                        ),
                )
                .child(
                    v_flex()
                        .id("tfiles")
                        .max_h(dp(240.))
                        .overflow_y_scroll()
                        .rounded(dp(8.))
                        .border_1()
                        .border_color(theme.border)
                        .children(rows),
                )
        });

        let default_ratio = AppStore::global(cx).read(cx).settings().seed_ratio;
        let current = self.seed_ratio;
        let ratio_label = match current {
            Some(r) => t!("add.torrent.ratio", ratio = format!("{r:.1}")).into_owned(),
            None => t!("add.torrent.ratio_default", ratio = format!("{default_ratio:.1}")).into_owned(),
        };

        v_flex()
            .gap_3()
            .child(header)
            .children(files)
            .when(magnet.is_some(), |this| {
                this.child(
                    Checkbox::new("pause-metadata")
                        .checked(self.pause_metadata)
                        .label(t!("add.torrent.pause_metadata").to_string())
                        .on_click(cx.listener(|this, v: &bool, _, cx| {
                            this.pause_metadata = *v;
                            cx.notify();
                        })),
                )
            })
            .child(div().h_px().bg(theme.border))
            .child(Self::field(
                t!("add.field.seed_until").to_string(),
                h_flex().child(
                    Button::new("seed-ratio")
                        
                        .label(ratio_label)
                        .dropdown_menu(move |menu, _, _| {
                            let mut menu = menu.menu_with_check(
                                t!("add.torrent.default_ratio", ratio = format!("{default_ratio:.1}")).to_string(),
                                current.is_none(),
                                Box::new(PickSeedRatio { percent: None }),
                            );
                            for p in RATIOS {
                                let r = p as f32 / 100.;
                                menu = menu.menu_with_check(
                                    t!("add.torrent.ratio", ratio = format!("{r:.1}")).to_string(),
                                    current.is_some_and(|c| (c - r).abs() < 0.001),
                                    Box::new(PickSeedRatio { percent: Some(p) }),
                                );
                            }
                            menu
                        })
                        .pressable("seed-ratio"),
                ),
                cx,
            ))
            .child(self.render_single_save_to(cx))
            .child(self.render_category(cx))
            .into_any_element()
    }

    pub(super) fn torrent_requests(&self, later: bool) -> Result<Vec<AddRequest>, String> {
        let mut req = AddRequest { seed_ratio: self.seed_ratio, ..self.request(later) };
        match &self.torrent {
            Some(t) => {
                req.uris.clear();
                req.torrent = Some(t.bytes.clone());
                req.metalink = t.metalink;
                if let Some(info) = &t.info {
                    let chosen: Vec<u64> =
                        info.files.iter().zip(&self.picked).filter(|(_, p)| **p).map(|(f, _)| f.index).collect();
                    if chosen.is_empty() {
                        return Err(t!("add.error.no_file").into_owned());
                    }
                    if chosen.len() < info.files.len() {
                        req.select_files = chosen;
                    }
                }
            }
            None => req.pause_metadata = self.pause_metadata,
        }
        Ok(vec![req])
    }
}
