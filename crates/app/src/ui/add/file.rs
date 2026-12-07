//! The page for one plain file.

use super::{AddDownload, Mode};
use crate::ui::kit::{PressableExt as _, category_icon, dp, muted_text};
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, v_flex};
use crate::ui::kit::h_flex;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rust_i18n::t;
use yadm_core::video::{self, Route};
use yadm_core::{AddRequest, format, name_from_uri};

impl AddDownload {
    pub(super) fn render_file(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let link = self.links.first().cloned().unwrap_or_default();
        let host = url_host(&link);
        let category = self.effective_category(cx);
        let maybe_video = video::route(&link) == Route::Probe;
        let advanced = self.advanced;

        v_flex()
            .gap_3()
            .child(
                h_flex()
                    .gap_3()
                    .p_3()
                    .rounded(dp(10.))
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.muted.opacity(0.4))
                    .child(
                        div()
                            .size(dp(40.))
                            .flex_none()
                            .rounded(dp(8.))
                            .bg(theme.primary.opacity(0.15))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(Icon::new(category_icon(category)).text_color(theme.primary)),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .child(Input::new(&self.filename).small())
                            .child(muted_text(t!("add.file.name_from_link", name = name_from_uri(&link)).to_string(), cx).truncate())
                            .when_some(host, |this, h| this.child(muted_text(t!("add.file.from_host", host = h).to_string(), cx))),
                    ),
            )
            .when(maybe_video, |this| {
                this.child(
                    h_flex()
                        .gap_2()
                        .child(muted_text(t!("add.file.video_question").to_string(), cx))
                        .child(div().flex_1())
                        .child(
                            Button::new("look-video")
                                .small()
                                .ghost()
                                .icon(Icon::new(Lucide::Film))
                                .label(t!("add.file.look_for_video").to_string())
                                .on_click(cx.listener(|this, _, window, cx| this.set_mode(Mode::Video, window, cx)))
                                .pressable("look-video"),
                        ),
                )
            })
            .child(self.render_single_save_to(cx))
            .child(self.render_category(cx))
            .child(
                h_flex().child(
                    Button::new("advanced")
                        .ghost()
                        .small()
                        .icon(Icon::new(if advanced { Lucide::ChevronDown } else { crate::ui::kit::chevron_forward() }))
                        .label(t!("add.file.advanced").to_string())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.advanced = !this.advanced;
                            cx.notify();
                        }))
                        .pressable("advanced"),
                ),
            )
            .when(advanced, |this| {
                this.child(Self::field(t!("add.field.connections").to_string(), div().w(dp(160.)).child(Input::new(&self.connections).small()), cx))
                    .child(Self::field(t!("add.field.speed_limit").to_string(), div().w(dp(220.)).child(Input::new(&self.limit).small()), cx))
                    .child(Self::field(t!("add.field.checksum").to_string(), Input::new(&self.checksum).small(), cx))
            })
            .into_any_element()
    }

    /// Speed limit and connections from the advanced fields.
    pub(super) fn tuning(&self, cx: &App) -> Result<(Option<u64>, Option<u32>), String> {
        let limit = self.limit.read(cx).value().trim().to_string();
        let speed_limit = if limit.is_empty() {
            None
        } else {
            Some(format::parse_rate(&limit).ok_or_else(|| t!("add.error.bad_speed_limit").into_owned())?).filter(|v| *v > 0)
        };
        let conns = self.connections.read(cx).value().trim().to_string();
        let connections = if conns.is_empty() {
            None
        } else {
            match conns.parse::<u32>() {
                Ok(n) if (1..=64).contains(&n) => Some(n),
                _ => return Err(t!("add.error.bad_connections").into_owned()),
            }
        };
        Ok((speed_limit, connections))
    }

    pub(super) fn file_requests(&self, later: bool, cx: &App) -> Result<Vec<AddRequest>, String> {
        let (speed_limit, connections) = self.tuning(cx)?;
        let checksum = format::checksum(&self.checksum.read(cx).value()).transpose()?;
        let filename = self.filename.read(cx).value().trim().to_string();
        Ok(vec![AddRequest {
            filename: (!filename.is_empty()).then_some(filename),
            speed_limit,
            connections: connections.or(self.base.connections),
            checksum,
            ..self.request(later)
        }])
    }
}

/// The host part of a URL, without credentials or port.
pub(super) fn url_host(link: &str) -> Option<String> {
    let rest = link.split_once("://")?.1;
    let authority = rest.split(['/', '?', '#']).next()?;
    let host = authority.rsplit('@').next()?;
    let host = if host.starts_with('[') { host.split_inclusive(']').next()? } else { host.split(':').next()? };
    (!host.is_empty()).then(|| host.to_string())
}

#[cfg(test)]
mod tests {
    #[test]
    fn hosts() {
        assert_eq!(super::url_host("https://user@cdn.example.com:8080/a?b").as_deref(), Some("cdn.example.com"));
        assert_eq!(super::url_host("ftp://[::1]:21/x").as_deref(), Some("[::1]"));
        assert_eq!(super::url_host("magnet:?xt=1"), None);
    }
}
