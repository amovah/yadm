//! The page for a video or audio download through yt-dlp.

use super::{AddDownload, Mode};
use crate::store::AppStore;
use crate::ui::kit::{PressableExt as _, dp, muted_text};
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::radio::Radio;
use gpui_kit::component::{ActiveTheme as _, Icon, Selectable as _, Sizable as _, v_flex};
use crate::ui::kit::{Mirror as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rust_i18n::t;
use yadm_core::video::{self, QualityOption, VideoInfo};
use yadm_core::{AddRequest, Category, VideoMeta, format};

/// yt-dlp lookup for the pasted link.
pub(super) enum VideoState {
    None,
    Probing(String),
    Ready {
        url: String,
        info: Box<VideoInfo>,
        options: Vec<QualityOption>,
        selected: usize,
        /// The option the settings prefer, marked "Recommended".
        preferred: usize,
    },
    Failed {
        url: String,
        error: String,
    },
}

impl VideoState {
    pub(super) fn url(&self) -> Option<&str> {
        match self {
            VideoState::None => None,
            VideoState::Probing(u) | VideoState::Ready { url: u, .. } | VideoState::Failed { url: u, .. } => Some(u),
        }
    }

    pub(super) fn selected(&self) -> Option<&QualityOption> {
        match self {
            VideoState::Ready { options, selected, .. } => options.get(*selected),
            _ => None,
        }
    }

    pub(super) fn select(&mut self, index: usize) {
        if let VideoState::Ready { options, selected, .. } = self {
            *selected = index.min(options.len().saturating_sub(1));
        }
    }
}

impl AddDownload {
    pub(super) fn start_probe(&mut self, url: String, window: &mut Window, cx: &mut Context<Self>) {
        let store = AppStore::global(cx);
        let tools = store.read(cx).snapshot().tools.clone();
        let settings = store.read(cx).settings().clone();
        if tools.ytdlp.is_none() {
            self.video = VideoState::Failed {
                url,
                error: t!("add.video.no_ytdlp").into_owned(),
            };
            return;
        }
        self.video = VideoState::Probing(url.clone());
        self._probe = Some(cx.spawn_in(window, async move |this, cx| {
            let (u, t, v) = (url.clone(), tools.clone(), settings.video.clone());
            let proxy = settings.proxy.clone();
            let res = cx.background_spawn(async move { video::probe(&t, &v, &proxy, &u) }).await;
            this.update(cx, |this, cx| {
                if this.video.url() != Some(url.as_str()) {
                    return;
                }
                this.video = match res {
                    Ok(info) => {
                        let options = video::quality_options(&info, tools.ffmpeg.is_some());
                        let preferred = video::default_option(&options, &settings.video.default_quality);
                        if options.is_empty() {
                            VideoState::Failed { url, error: t!("add.video.no_formats").into_owned() }
                        } else {
                            this.audio = options[preferred].audio_only;
                            VideoState::Ready { url, info: Box::new(info), options, selected: preferred, preferred }
                        }
                    }
                    Err(e) => VideoState::Failed { url, error: format!("{e:#}") },
                };
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Switches between the video and audio-only qualities, keeping a choice
    /// from the shown group selected.
    fn show_audio(&mut self, audio: bool, cx: &mut Context<Self>) {
        self.audio = audio;
        if let VideoState::Ready { options, selected, preferred, .. } = &mut self.video
            && options[*selected].audio_only != audio
        {
            *selected = if options[*preferred].audio_only == audio {
                *preferred
            } else {
                options.iter().position(|o| o.audio_only == audio).unwrap_or(*selected)
            };
        }
        cx.notify();
    }

    pub(super) fn render_video(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let link = self.links.first().cloned().unwrap_or_default();
        let has_ffmpeg = AppStore::global(cx).read(cx).snapshot().tools.ffmpeg.is_some();
        let card = v_flex().gap_2().p_3().rounded(dp(8.)).border_1().border_color(theme.border).bg(theme.muted.opacity(0.4));
        let body = match &self.video {
            VideoState::None | VideoState::Probing(_) => card
                .child(
                    h_flex()
                        .gap_2()
                        .child(gpui_kit::component::spinner::Spinner::new())
                        .child(div().text_size(dp(15.)).text_color(theme.muted_foreground).child(t!("add.video.looking_up").to_string())),
                )
                .into_any_element(),
            VideoState::Failed { error, .. } => card
                .child(
                    h_flex()
                        .gap_2()
                        .items_start()
                        .child(Icon::new(Lucide::CircleAlert).small().text_color(theme.danger))
                        .child(div().flex_1().text_size(dp(15.)).child(error.clone())),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .child(div().flex_1())
                        .child(
                            Button::new("retry-video")
                                
                                .ghost()
                                .icon(Icon::new(Lucide::RotateCw))
                                .label(t!("add.video.retry").to_string())
                                .on_click(cx.listener(move |this, _, window, cx| this.start_probe(link.clone(), window, cx)))
                                .pressable("retry-video"),
                        )
                        .child(
                            Button::new("as-file")
                                
                                .label(t!("add.video.as_file").to_string())
                                .on_click(cx.listener(|this, _, window, cx| this.set_mode(Mode::File, window, cx)))
                                .pressable("as-file"),
                        ),
                )
                .into_any_element(),
            VideoState::Ready { info, options, selected, preferred, .. } => {
                let meta: Vec<String> = [
                    info.uploader.clone(),
                    info.duration.map(|d| format::duration(d as u64)),
                    info.extractor_key.clone(),
                ]
                .into_iter()
                .flatten()
                .collect();
                let has_audio = options.iter().any(|o| o.audio_only);
                let has_video = options.iter().any(|o| !o.audio_only);
                let audio = self.audio;
                let rows = options.iter().enumerate().filter(|(_, o)| o.audio_only == audio).map(|(i, o)| {
                    let checked = i == *selected;
                    let pick = cx.listener(move |this, _, _, cx| {
                        this.video.select(i);
                        cx.notify();
                    });
                    h_flex()
                        .id(SharedString::from(format!("quality-{i}")))
                        .gap_2()
                        .h(dp(34.))
                        .px_3()
                        .border_t_1()
                        .border_color(theme.border)
                        .when(checked, |this| this.bg(theme.primary.opacity(0.1)))
                        .hover(|this| this.bg(theme.secondary_hover))
                        .cursor_pointer()
                        .on_click(pick)
                        .child(
                            Radio::new(SharedString::from(format!("quality-radio-{i}")))
                                .checked(checked)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.video.select(i);
                                    cx.notify();
                                })),
                        )
                        .child(div().flex_1().text_size(dp(15.)).when(checked, |this| this.font_weight(FontWeight::MEDIUM)).child(o.label.clone()))
                        .when(i == *preferred, |this| {
                            this.child(
                                div()
                                    .px_1p5()
                                    .rounded(dp(4.))
                                    .border_1()
                                    .border_color(theme.primary.opacity(0.4))
                                    .text_size(dp(13.))
                                    .text_color(theme.primary)
                                    .child(t!("add.video.recommended").to_string()),
                            )
                        })
                        .child(
                            div()
                                .w(dp(80.))
                                .text_end()
                                .text_size(dp(15.))
                                .text_color(theme.muted_foreground)
                                .child(o.est_size.map(|n| format!("~ {}", format::bytes(n))).unwrap_or_default()),
                        )
                });
                v_flex()
                    .gap_3()
                    .child(
                        h_flex()
                            .gap_3()
                            .child(
                                div()
                                    .size(dp(48.))
                                    .flex_none()
                                    .rounded(dp(8.))
                                    .bg(theme.secondary)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(Icon::new(if audio { Lucide::Music } else { Lucide::Film }).text_color(theme.muted_foreground)),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap_1()
                                    .child(div().text_size(dp(15.)).font_weight(FontWeight::MEDIUM).line_clamp(2).child(info.title.clone()))
                                    .when(!meta.is_empty(), |this| this.child(muted_text(meta.join(" · "), cx))),
                            ),
                    )
                    .when(has_audio && has_video, |this| {
                        this.child(
                            h_flex()
                                .gap_1()
                                .p_0p5()
                                .rounded(dp(8.))
                                .border_1()
                                .border_color(theme.border)
                                .child(
                                    Button::new("show-video")
                                        
                                        .ghost()
                                        .flex_1()
                                        .selected(!audio)
                                        .icon(Icon::new(Lucide::Film))
                                        .label(t!("add.video.show_video").to_string())
                                        .on_click(cx.listener(|this, _, _, cx| this.show_audio(false, cx))),
                                )
                                .child(
                                    Button::new("show-audio")
                                        
                                        .ghost()
                                        .flex_1()
                                        .selected(audio)
                                        .icon(Icon::new(Lucide::Music))
                                        .label(t!("add.video.show_audio").to_string())
                                        .on_click(cx.listener(|this, _, _, cx| this.show_audio(true, cx))),
                                ),
                        )
                    })
                    .child(
                        v_flex()
                            .id("qualities")
                            .max_h(dp(250.))
                            .overflow_y_scroll()
                            .rounded(dp(8.))
                            .border_1()
                            .border_color(theme.border)
                            .mt(dp(-1.))
                            .children(rows),
                    )
                    .when(!has_ffmpeg, |this| {
                        this.child(muted_text(t!("add.video.no_ffmpeg").to_string(), cx))
                    })
                    .into_any_element()
            }
        };
        v_flex()
            .gap_3()
            .child(body)
            .child(Self::field(t!("add.field.file_name").to_string(), Input::new(&self.filename), cx))
            .child(self.render_single_save_to(cx))
            .child(self.render_category(cx))
            .into_any_element()
    }

    pub(super) fn video_requests(&self, later: bool, cx: &App) -> Result<Vec<AddRequest>, String> {
        let (info, option) = match &self.video {
            VideoState::Ready { info, options, selected, .. } => (info, &options[*selected]),
            VideoState::Failed { .. } => return Err(t!("add.error.video_failed").into_owned()),
            _ => return Err(t!("add.error.video_pending").into_owned()),
        };
        let typed = self.filename.read(cx).value().trim().to_string();
        let filename = if typed.is_empty() { info.title.trim().to_string() } else { typed };
        Ok(vec![AddRequest {
            filename: (!filename.is_empty()).then_some(filename),
            category: Some(self.category.unwrap_or(if option.audio_only { Category::Audio } else { Category::Video })),
            video: Some(VideoMeta {
                selector: option.selector.clone(),
                quality_label: option.label.clone(),
                audio_format: option.audio_format.clone(),
                est_size: option.est_size,
                ..Default::default()
            }),
            ..self.request(later)
        }])
    }
}
