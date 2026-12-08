//! The page for several links at once: pick which to download.

use super::file::url_host;
use super::{AddDownload, PickBatchQuality, is_link};
use crate::store::AppStore;
use crate::ui::kit::{PressableExt as _, category_icon, dp, muted_text};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::Input;
use gpui_kit::component::menu::DropdownMenu as _;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, v_flex};
use crate::ui::kit::h_flex;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rust_i18n::t;
use std::collections::HashSet;
use yadm_core::video::{self, Route};
use yadm_core::{AddRequest, Category, VideoMeta, name_from_uri};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Status {
    File,
    Video,
    Magnet,
    /// Pasted more than once; only the first copy is picked.
    Duplicate,
    /// Already in the download list.
    Known,
    /// Not a link YADM can download.
    Invalid,
}

impl Status {
    fn label(self) -> String {
        match self {
            Status::File => t!("add.batch.status.file"),
            Status::Video => t!("add.batch.status.video"),
            Status::Magnet => t!("add.batch.status.magnet"),
            Status::Duplicate => t!("add.batch.status.duplicate"),
            Status::Known => t!("add.batch.status.known"),
            Status::Invalid => t!("add.batch.status.invalid"),
        }
        .into_owned()
    }
}

pub(super) struct Row {
    url: String,
    name: String,
    host: String,
    category: Category,
    status: Status,
    pub(super) checked: bool,
}

/// Video quality choices for the batch's video links: max height, audio format.
pub(super) const QUALITIES: [(Option<u32>, Option<&str>); 8] = [
    (None, None),
    (Some(2160), None),
    (Some(1440), None),
    (Some(1080), None),
    (Some(720), None),
    (Some(480), None),
    (None, Some("m4a")),
    (None, Some("mp3")),
];

/// The label of a [`QUALITIES`] entry.
fn quality_label(index: usize) -> String {
    match QUALITIES[index] {
        (_, Some(audio)) => t!("add.batch.quality.audio", format = audio.to_uppercase()),
        (Some(height), None) => t!("add.batch.quality.up_to", height = height),
        (None, None) => t!("add.batch.quality.best"),
    }
    .into_owned()
}

/// The [`QUALITIES`] entry matching the video settings' default quality.
pub(super) fn default_quality(pref: &str) -> usize {
    match pref {
        "audio" => 6,
        h => h
            .parse::<u32>()
            .ok()
            .and_then(|max| QUALITIES.iter().position(|(q, _)| q.is_some_and(|q| q <= max)))
            .unwrap_or(0),
    }
}

/// Classifies pasted links against each other and the download list.
pub(super) fn rows(links: &[String], cx: &App) -> Vec<Row> {
    let known: HashSet<String> = AppStore::global(cx)
        .read(cx)
        .snapshot()
        .downloads
        .iter()
        .flat_map(|d| d.uris.iter().cloned())
        .collect();
    classify(links, &known)
}

fn classify(links: &[String], known: &HashSet<String>) -> Vec<Row> {
    let mut seen = HashSet::new();
    links
        .iter()
        .map(|url| {
            let status = if !is_link(url) {
                Status::Invalid
            } else if !seen.insert(url.clone()) {
                Status::Duplicate
            } else if known.contains(url) {
                Status::Known
            } else if url.starts_with("magnet:") {
                Status::Magnet
            } else if video::route(url) == Route::Video {
                Status::Video
            } else {
                Status::File
            };
            let name = name_from_uri(url);
            let category = match status {
                Status::Magnet => Category::Torrents,
                Status::Video => Category::Video,
                _ => Category::from_name(&name),
            };
            Row {
                host: url_host(url).unwrap_or_default(),
                checked: matches!(status, Status::File | Status::Video | Status::Magnet),
                url: url.clone(),
                name,
                category,
                status,
            }
        })
        .collect()
}

/// Case-insensitive match of `name` against `filter`: a substring, or a
/// pattern where `*` stands for any text.
fn matches(filter: &str, name: &str) -> bool {
    let (f, n) = (filter.trim().to_lowercase(), name.to_lowercase());
    if f.is_empty() {
        return true;
    }
    if !f.contains('*') {
        return n.contains(&f);
    }
    let parts: Vec<&str> = f.split('*').collect();
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if !n.starts_with(first) || !n.ends_with(last) || n.len() < first.len() + last.len() {
        return false;
    }
    let mut rest = &n[first.len()..n.len() - last.len()];
    for p in &parts[1..parts.len() - 1] {
        match rest.find(p) {
            Some(i) => rest = &rest[i + p.len()..],
            None => return false,
        }
    }
    true
}

impl AddDownload {
    /// Rows shown under the current kind chip and filter, by index.
    fn visible_rows(&self, cx: &App) -> Vec<usize> {
        let filter = self.search.read(cx).value().to_string();
        self.rows
            .iter()
            .enumerate()
            .filter(|(_, r)| self.kind_filter.is_none_or(|c| r.category == c))
            .filter(|(_, r)| matches(&filter, &r.name) || matches(&filter, &r.url))
            .map(|(i, _)| i)
            .collect()
    }

    pub(super) fn batch_summary(&self) -> String {
        t!("add.batch.summary", count = self.rows.iter().filter(|r| r.checked).count(), total = self.rows.len()).into_owned()
    }

    pub(super) fn render_batch(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let visible = self.visible_rows(cx);
        let selectable: Vec<usize> = visible.iter().copied().filter(|i| self.rows[*i].status != Status::Invalid).collect();
        let all_checked = !selectable.is_empty() && selectable.iter().all(|i| self.rows[*i].checked);

        let mut counts: Vec<(Category, usize)> = vec![];
        for r in &self.rows {
            match counts.iter_mut().find(|(c, _)| *c == r.category) {
                Some((_, n)) => *n += 1,
                None => counts.push((r.category, 1)),
            }
        }
        counts.sort_by_key(|(c, _)| Category::ALL.iter().position(|a| a == c));
        let chip = |id: String, label: String, selected: bool, kind: Option<Category>, cx: &mut Context<Self>| {
            Button::new(SharedString::from(id.clone()))
                .xsmall()
                .ghost()
                .selected(selected)
                .label(label)
                .when_some(kind, |b, c| b.icon(Icon::new(category_icon(c))))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.kind_filter = kind;
                    cx.notify();
                }))
                .pressable(SharedString::from(id))
        };
        let mut chips = vec![chip("kind-all".into(), t!("add.batch.kind_all", n = self.rows.len()).into_owned(), self.kind_filter.is_none(), None, cx)];
        if counts.len() > 1 {
            for (c, n) in &counts {
                chips.push(chip(format!("kind-{}", c.as_str()), format!("{} {n}", c.label()), self.kind_filter == Some(*c), Some(*c), cx));
            }
        }

        let ids = selectable.clone();
        let header = h_flex()
            .gap_2()
            .h(dp(30.))
            .px_3()
            .bg(theme.muted.opacity(0.4))
            .text_size(dp(13.))
            .text_color(theme.muted_foreground)
            .child(
                Checkbox::new("batch-all")
                    .checked(all_checked)
                    .on_click(cx.listener(move |this, v: &bool, _, cx| {
                        for i in &ids {
                            this.rows[*i].checked = *v;
                        }
                        cx.notify();
                    })),
            )
            .child(div().flex_1().child(t!("add.batch.column.name").to_string()))
            .child(div().w(dp(160.)).child(t!("add.batch.column.host").to_string()))
            .child(div().w(dp(96.)).child(t!("add.batch.column.status").to_string()));

        let rows = visible.iter().map(|&i| {
            let r = &self.rows[i];
            let color = match r.status {
                Status::Duplicate | Status::Known => theme.warning,
                Status::Invalid => theme.danger,
                _ => theme.muted_foreground,
            };
            let dim = !r.checked;
            h_flex()
                .id(SharedString::from(format!("row-{i}")))
                .gap_2()
                .h(dp(32.))
                .px_3()
                .border_t_1()
                .border_color(theme.border)
                .child(
                    Checkbox::new(SharedString::from(format!("row-check-{i}")))
                        .checked(r.checked)
                        .disabled(r.status == Status::Invalid)
                        .on_click(cx.listener(move |this, v: &bool, _, cx| {
                            this.rows[i].checked = *v;
                            cx.notify();
                        })),
                )
                .child(Icon::new(category_icon(r.category)).small().text_color(theme.muted_foreground))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(dp(15.))
                        .when(dim, |this| this.text_color(theme.muted_foreground))
                        .child(r.name.clone()),
                )
                .child(div().w(dp(160.)).truncate().text_size(dp(15.)).text_color(theme.muted_foreground).child(r.host.clone()))
                .child(div().w(dp(96.)).text_size(dp(15.)).text_color(color).child(r.status.label()))
        });

        let has_video = self.rows.iter().any(|r| r.checked && r.status == Status::Video);
        let quality = self.batch_quality;
        let has_ffmpeg = AppStore::global(cx).read(cx).snapshot().tools.ffmpeg.is_some();
        let dir_label = match &self.dir {
            Some(d) => crate::platform::tilde_path(d),
            None => t!("add.batch.category_folders").into_owned(),
        };

        v_flex()
            .gap_3()
            .child(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .children(chips)
                    .child(div().flex_1())
                    .child(div().w(dp(200.)).child(Input::new(&self.search))),
            )
            .child(
                v_flex()
                    .rounded(dp(8.))
                    .border_1()
                    .border_color(theme.border)
                    .overflow_hidden()
                    .child(header)
                    .child(v_flex().id("batch-rows").max_h(dp(290.)).overflow_y_scroll().children(rows))
                    .when(visible.is_empty(), |this| {
                        this.child(div().p_3().border_t_1().border_color(theme.border).child(muted_text(t!("add.batch.no_match").to_string(), cx)))
                    }),
            )
            .child(self.render_save_to(dir_label, cx))
            .child(Self::field(t!("add.field.subfolder").to_string(), div().w(dp(260.)).child(Input::new(&self.subfolder)), cx))
            .when(has_video, |this| {
                this.child(Self::field(
                    t!("add.field.video_links").to_string(),
                    h_flex().child(
                        Button::new("batch-quality")
                            
                            .label(quality_label(quality))
                            .dropdown_menu(move |menu, _, _| {
                                let mut menu = menu;
                                for (i, (_, audio)) in QUALITIES.iter().enumerate() {
                                    if *audio == Some("mp3") && !has_ffmpeg {
                                        continue;
                                    }
                                    menu = menu.menu_with_check(quality_label(i), i == quality, Box::new(PickBatchQuality { index: i }));
                                }
                                menu
                            })
                            .pressable("batch-quality"),
                    ),
                    cx,
                ))
            })
            .into_any_element()
    }

    pub(super) fn batch_requests(&self, later: bool, cx: &App) -> Result<Vec<AddRequest>, String> {
        let chosen: Vec<&Row> = self.rows.iter().filter(|r| r.checked).collect();
        if chosen.is_empty() {
            return Err(t!("add.error.no_link_picked").into_owned());
        }
        let settings = AppStore::global(cx).read(cx).settings().clone();
        let has_ffmpeg = AppStore::global(cx).read(cx).snapshot().tools.ffmpeg.is_some();
        let sub = self.subfolder.read(cx).value().trim().to_string();
        if sub.contains("..") || sub.starts_with(['/', '\\']) {
            return Err(t!("add.error.bad_subfolder").into_owned());
        }
        let (height, audio) = QUALITIES[self.batch_quality];
        let label = quality_label(self.batch_quality);
        Ok(chosen
            .into_iter()
            .map(|r| {
                let video = r.status == Status::Video;
                let category = match (video, audio) {
                    (true, Some(_)) => Category::Audio,
                    _ => self.category.unwrap_or(r.category),
                };
                let dir = match (&self.dir, sub.is_empty()) {
                    (Some(d), true) => Some(d.clone()),
                    (Some(d), false) => Some(d.join(&sub)),
                    (None, false) => Some(settings.dir_for(category).join(&sub)),
                    (None, true) => None,
                };
                AddRequest {
                    uris: vec![r.url.clone()],
                    dir,
                    category: (video || self.category.is_some()).then_some(category),
                    filename: None,
                    start_paused: later,
                    video: video.then(|| VideoMeta {
                        selector: match audio {
                            Some(_) => "ba[ext=m4a]/ba/b".into(),
                            None => video::selector_for(height, has_ffmpeg),
                        },
                        quality_label: label.clone(),
                        audio_format: audio.filter(|a| *a == "mp3").map(str::to_owned),
                        ..Default::default()
                    }),
                    ..self.base.clone()
                }
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::{Status, classify, default_quality, matches};
    use std::collections::HashSet;
    use yadm_core::Category;

    #[test]
    fn classifies() {
        let links: Vec<String> = [
            "https://a.example/one.zip",
            "https://a.example/one.zip",
            "https://www.youtube.com/watch?v=abc",
            "magnet:?xt=urn:btih:abc&dn=Thing",
            "https://a.example/old.pdf",
            "nonsense",
        ]
        .map(String::from)
        .to_vec();
        let known = HashSet::from(["https://a.example/old.pdf".to_string()]);
        let rows = classify(&links, &known);
        let st: Vec<Status> = rows.iter().map(|r| r.status).collect();
        assert_eq!(
            st,
            [Status::File, Status::Duplicate, Status::Video, Status::Magnet, Status::Known, Status::Invalid]
        );
        let checked: Vec<bool> = rows.iter().map(|r| r.checked).collect();
        assert_eq!(checked, [true, false, true, true, false, false]);
        assert_eq!(rows[0].host, "a.example");
        assert_eq!(rows[3].name, "Thing");
        assert_eq!(rows[3].category, Category::Torrents);
    }

    #[test]
    fn filters() {
        assert!(matches("", "x"));
        assert!(matches("ZIP", "a.zip"));
        assert!(matches("*.zip", "slides.ZIP"));
        assert!(matches("lec*mp4", "lecture-01.mp4"));
        assert!(!matches("*.zip", "a.rar"));
        assert!(!matches("a*a", "a"));
        assert!(matches("*", "anything"));
    }

    #[test]
    fn default_qualities() {
        assert_eq!(default_quality("best"), 0);
        assert_eq!(default_quality("1080"), 3);
        assert_eq!(default_quality("900"), 4);
        assert_eq!(default_quality("audio"), 6);
    }
}
