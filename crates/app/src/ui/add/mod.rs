//! "New download" dialog. It opens on a single link box; once links are
//! pasted it moves on to the page that fits them: a plain file, a video or
//! audio download, a torrent, or a batch of links to pick from.

mod batch;
mod file;
mod torrent;
mod video;

use super::kit::PressableExt as _;
use super::kit::{category_icon, kbd_on, muted_text};
use crate::platform::{keys, shortcut};
use crate::store::AppStore;
use crate::ui::kit::dp;
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::DropdownMenu as _;
use gpui_kit::component::{ActiveTheme as _, Icon, Selectable as _, Sizable as _, WindowExt as _, v_flex};
use crate::ui::kit::{Mirror as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rust_i18n::t;
use std::cell::Cell;
use std::path::{Path, PathBuf};
use yadm_core::torrent::TorrentInfo;
use yadm_core::video::{Route, route};
use yadm_core::{AddRequest, Category, Command};

use batch::Row;
use video::VideoState;

gpui_kit::actions!(yadm_add, [Submit]);

/// Category choice; `None` means auto-detect.
#[derive(Clone, PartialEq, Debug, serde::Deserialize, schemars::JsonSchema, Action)]
#[action(namespace = yadm_add)]
pub struct PickCategory {
    pub category: Option<String>,
}

/// Quality picked on the video page (index into the probed options).
#[derive(Clone, PartialEq, Debug, serde::Deserialize, schemars::JsonSchema, Action)]
#[action(namespace = yadm_add)]
pub struct PickQuality {
    pub index: usize,
}

/// Seed ratio picked on the torrent page, in hundredths; `None` keeps the setting.
#[derive(Clone, PartialEq, Debug, serde::Deserialize, schemars::JsonSchema, Action)]
#[action(namespace = yadm_add)]
pub struct PickSeedRatio {
    pub percent: Option<u32>,
}

/// Quality used for the video links of a batch (index into [`batch::QUALITIES`]).
#[derive(Clone, PartialEq, Debug, serde::Deserialize, schemars::JsonSchema, Action)]
#[action(namespace = yadm_add)]
pub struct PickBatchQuality {
    pub index: usize,
}

/// The page shown after the paste step.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    File,
    Video,
    Torrent,
    Batch,
}

impl Mode {
    const ALL: [Mode; 4] = [Mode::File, Mode::Video, Mode::Torrent, Mode::Batch];

    /// Stable name for element ids.
    fn id(self) -> &'static str {
        match self {
            Mode::File => "file",
            Mode::Video => "video",
            Mode::Torrent => "torrent",
            Mode::Batch => "batch",
        }
    }

    fn label(self) -> String {
        match self {
            Mode::File => t!("add.mode.file"),
            Mode::Video => t!("add.mode.video"),
            Mode::Torrent => t!("add.mode.torrent"),
            Mode::Batch => t!("add.mode.batch"),
        }
        .into_owned()
    }
}

/// A `.torrent` or `.metalink` file opened from disk.
struct LocalTorrent {
    name: String,
    bytes: Vec<u8>,
    metalink: bool,
    /// File list of a `.torrent`; `None` for metalinks or unreadable files.
    info: Option<TorrentInfo>,
}

const SCHEMES: [&str; 5] = ["http://", "https://", "ftp://", "sftp://", "magnet:"];

fn is_link(s: &str) -> bool {
    SCHEMES.iter().any(|p| s.starts_with(p))
}

/// Links in pasted text: one per whitespace-separated token, in order. A
/// trailing comma and one wrapping pair of quotes, brackets or `<>` are dropped;
/// anything else (a `)` that belongs to the URL) is kept.
fn parse_links(text: &str) -> Vec<String> {
    text.split_whitespace()
        .map(|t| {
            let t = t.strip_suffix(',').unwrap_or(t);
            for (open, close) in [('<', '>'), ('(', ')'), ('"', '"'), ('\'', '\'')] {
                if let Some(inner) = t.strip_prefix(open).and_then(|r| r.strip_suffix(close)) {
                    return inner;
                }
            }
            t
        })
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
        .collect()
}

pub struct AddDownload {
    /// Showing the link box rather than a page.
    pasting: bool,
    mode: Mode,
    paste: Entity<TextareaState>,
    /// Set by the link box's paste hook; the next change moves on by itself.
    pasted: bool,
    /// Links taken from the link box when leaving it.
    links: Vec<String>,
    torrent: Option<LocalTorrent>,

    dir: Option<PathBuf>,
    category: Option<Category>,
    /// Extra context carried from a browser request (headers, referer…).
    base: AddRequest,
    error: Option<String>,

    // File page.
    filename: Entity<InputState>,
    connections: Entity<InputState>,
    limit: Entity<InputState>,
    checksum: Entity<InputState>,
    advanced: bool,

    // Video page.
    video: VideoState,
    /// Showing the audio-only qualities.
    audio: bool,

    // Torrent page: selection per file of `torrent.info`.
    picked: Vec<bool>,
    pause_metadata: bool,
    seed_ratio: Option<f32>,

    // Batch page.
    rows: Vec<Row>,
    kind_filter: Option<Category>,
    search: Entity<InputState>,
    subfolder: Entity<InputState>,
    batch_quality: usize,

    /// Keeps the dialog's key bindings working once the link box is gone.
    focus: FocusHandle,
    _probe: Option<Task<()>>,
    _subs: Vec<Subscription>,
}

impl AddDownload {
    pub fn open(req: Option<AddRequest>, window: &mut Window, cx: &mut App) {
        let view = cx.new(|cx| Self::new(req.unwrap_or_default(), window, cx));
        let first = Cell::new(true);
        window.open_dialog(cx, move |dialog, window, cx| {
            if first.replace(false) {
                let v = view.read(cx);
                let focus = if v.pasting { v.paste.read(cx).focus_handle(cx) } else { v.focus.clone() };
                focus.focus(window, cx);
            }
            let wide = view.read(cx).wide();
            dialog
                .entrance(gpui_kit::component::dialog::DialogEntrance::None)
                .title(h_flex().gap_2().child(Icon::new(Lucide::ArrowDownToLine).small()).child(t!("add.title").to_string()))
                .w(dp(if wide { 720. } else { 600. }))
                .child(view.clone())
        });
    }

    fn new(req: AddRequest, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let paste = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 4)
                .submit_on_enter(true)
                .placeholder(t!("add.paste.placeholder").to_string())
                .default_value(req.uris.join("\n"))
        });
        let input = |placeholder: String, value: String, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder).default_value(value))
        };
        let filename = input(t!("add.file.name_placeholder").into_owned(), req.filename.clone().unwrap_or_default(), window, cx);
        let connections = input(t!("add.file.connections_placeholder").into_owned(), req.connections.map(|c| c.to_string()).unwrap_or_default(), window, cx);
        let limit = input(t!("add.file.limit_placeholder").into_owned(), String::new(), window, cx);
        let checksum = input(t!("add.file.checksum_placeholder").into_owned(), String::new(), window, cx);
        let search = input(t!("add.batch.filter_placeholder").into_owned(), String::new(), window, cx);
        let subfolder = input(t!("add.batch.subfolder_placeholder").into_owned(), String::new(), window, cx);
        let settings = AppStore::global(cx).read(cx).settings().clone();
        let batch_quality = batch::default_quality(&settings.video.default_quality);

        let mut subs = vec![
            cx.subscribe_in(&paste, window, |this, _, ev, window, cx| match ev {
                InputEvent::Change => {
                    this.error = None;
                    if std::mem::take(&mut this.pasted) {
                        this.advance(true, window, cx);
                    }
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => this.advance(false, window, cx),
                _ => {}
            }),
            cx.observe(&search, |_, _, cx| cx.notify()),
        ];
        for field in [&filename, &connections, &limit, &checksum, &subfolder] {
            subs.push(cx.subscribe_in(field, window, |this, _, ev, window, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    this.submit(false, window, cx);
                }
            }));
        }

        let mut this = Self {
            pasting: true,
            mode: Mode::File,
            paste,
            pasted: false,
            links: vec![],
            torrent: None,
            dir: req.dir.clone(),
            category: req.category,
            error: None,
            filename,
            connections,
            limit,
            checksum,
            advanced: false,
            video: VideoState::None,
            audio: false,
            picked: vec![],
            pause_metadata: false,
            seed_ratio: None,
            rows: vec![],
            kind_filter: None,
            search,
            subfolder,
            batch_quality,
            base: req,
            focus: cx.focus_handle(),
            _probe: None,
            _subs: subs,
        };
        // Links from the clipboard, the tray or the browser skip the link box.
        if let Some(bytes) = this.base.torrent.take() {
            let metalink = this.base.metalink;
            this.set_torrent(t!("add.torrent.default_name").into_owned(), bytes, metalink);
        }
        // No focus change here: `open` hasn't opened the dialog yet, and it
        // records the focused element as the place to return to on close. Its
        // first render focuses the page instead.
        if !this.base.uris.is_empty() || this.torrent.is_some() {
            this.leave_paste(true, window, cx);
        }
        this
    }

    /// Whether the dialog needs its wide layout (the batch table).
    fn wide(&self) -> bool {
        !self.pasting && self.mode == Mode::Batch
    }

    /// Leaves the link box for the page that fits what was pasted, and moves
    /// focus there. `auto` (a paste) stays put quietly when there's nothing
    /// usable yet.
    fn advance(&mut self, auto: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.leave_paste(auto, window, cx) {
            self.focus.focus(window, cx);
        }
    }

    /// [`Self::advance`] without the focus change. Returns whether the link
    /// box was left.
    fn leave_paste(&mut self, auto: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let links = parse_links(&self.paste.read(cx).value());
        if links.is_empty() && self.torrent.is_none() {
            if !auto {
                self.error = Some(t!("add.error.no_link").into_owned());
            }
            cx.notify();
            return false;
        }
        if links.len() == 1 && !is_link(&links[0]) {
            self.error = Some(t!("add.error.not_a_link", link = links[0]).into_owned());
            cx.notify();
            return false;
        }
        if !links.is_empty() {
            self.torrent = None;
        }
        if links != self.links {
            self.links = links;
            self.rows = batch::rows(&self.links, cx);
            self.kind_filter = None;
            self.video = VideoState::None;
            self._probe = None;
        }
        self.error = None;
        self.pasting = false;
        self.set_mode(self.detect(), window, cx);
        true
    }

    /// The page the pasted links most likely want.
    fn detect(&self) -> Mode {
        match self.links.as_slice() {
            _ if self.torrent.is_some() && self.links.is_empty() => Mode::Torrent,
            [one] if one.starts_with("magnet:") => Mode::Torrent,
            [one] if route(one) == Route::Video => Mode::Video,
            [_] => Mode::File,
            _ => Mode::Batch,
        }
    }

    /// Whether a page makes sense for what was pasted.
    fn available(&self, mode: Mode) -> bool {
        let single_web = self.torrent.is_none()
            && matches!(self.links.as_slice(), [one] if !one.starts_with("magnet:"));
        match mode {
            Mode::File => single_web,
            Mode::Video => single_web && self.links[0].starts_with("http"),
            Mode::Torrent => {
                self.torrent.is_some() || matches!(self.links.as_slice(), [one] if one.starts_with("magnet:"))
            }
            Mode::Batch => self.links.len() > 1,
        }
    }

    fn set_mode(&mut self, mode: Mode, window: &mut Window, cx: &mut Context<Self>) {
        self.mode = mode;
        self.error = None;
        if mode == Mode::Video
            && let [link] = self.links.as_slice()
            && self.video.url() != Some(link.as_str())
        {
            self.start_probe(link.clone(), window, cx);
        }
        cx.notify();
    }

    fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pasting = true;
        self.error = None;
        self.paste.read(cx).focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    fn set_torrent(&mut self, name: String, bytes: Vec<u8>, metalink: bool) {
        let info = (!metalink).then(|| yadm_core::torrent::parse(&bytes).ok()).flatten();
        self.picked = info.as_ref().map(|i| vec![true; i.files.len()]).unwrap_or_default();
        let name = info.as_ref().map(|i| i.name.clone()).filter(|n| !n.is_empty()).unwrap_or(name);
        self.torrent = Some(LocalTorrent { name, bytes, metalink, info });
    }

    /// Opens a `.torrent`/`.metalink` file and shows the torrent page.
    fn load_torrent(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        let metalink = match ext.as_str() {
            "torrent" => false,
            "metalink" | "meta4" => true,
            _ => {
                self.error = Some(t!("add.error.wrong_file_type").into_owned());
                cx.notify();
                return;
            }
        };
        match std::fs::read(path) {
            Ok(bytes) => {
                if !metalink && let Err(e) = yadm_core::torrent::parse(&bytes) {
                    self.error = Some(t!("add.error.bad_torrent", error = e).into_owned());
                    cx.notify();
                    return;
                }
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                self.set_torrent(name, bytes, metalink);
                self.links.clear();
                self.paste.update(cx, |p, cx| p.set_value("", window, cx));
                self.pasting = false;
                self.focus.focus(window, cx);
                self.set_mode(Mode::Torrent, window, cx);
            }
            Err(e) => self.error = Some(t!("add.error.read_failed", error = e).into_owned()),
        }
        cx.notify();
    }

    fn pick_torrent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some(t!("add.prompt.open").into_owned().into()) });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            this.update_in(cx, |this, window, cx| this.load_torrent(&path, window, cx)).ok();
        })
        .detach();
    }

    fn pick_dir(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some(t!("add.prompt.save_here").into_owned().into()) });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(p) = paths.into_iter().next()
            {
                this.update(cx, |this, cx| {
                    this.dir = Some(p);
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    /// The category the engine will use when left on Auto, so "Save to" can
    /// show the folder it resolves to.
    fn effective_category(&self, cx: &App) -> Category {
        if let Some(c) = self.category {
            return c;
        }
        match self.mode {
            Mode::Torrent => Category::Torrents,
            Mode::Video => match self.video.selected() {
                Some(o) if o.audio_only => Category::Audio,
                _ => Category::Video,
            },
            _ => {
                let name = self.filename.read(cx).value().trim().to_string();
                let name = if name.is_empty() { self.links.first().cloned().unwrap_or_default() } else { name };
                Category::from_name(&name)
            }
        }
    }

    /// The request every page starts from.
    fn request(&self, later: bool) -> AddRequest {
        AddRequest {
            uris: self.links.clone(),
            dir: self.dir.clone(),
            category: self.category,
            start_paused: later,
            torrent: None,
            metalink: false,
            ..self.base.clone()
        }
    }

    fn submit(&mut self, later: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.pasting {
            self.advance(false, window, cx);
            return;
        }
        let result = match self.mode {
            Mode::File => self.file_requests(later, cx),
            Mode::Video => self.video_requests(later, cx),
            Mode::Torrent => self.torrent_requests(later),
            Mode::Batch => self.batch_requests(later, cx),
        };
        match result {
            Ok(reqs) => {
                let store = AppStore::global(cx);
                for req in reqs {
                    store.read(cx).send(Command::Add(req));
                }
                window.close_dialog(cx);
            }
            Err(e) => {
                self.error = Some(e);
                cx.notify();
            }
        }
    }
}

// ---- shared pieces --------------------------------------------------------

impl AddDownload {
    fn render_paste(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let weak = cx.entity().downgrade();
        v_flex()
            .gap_3()
            .pt_2()
            .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child(t!("add.paste.title").to_string()))
            .child(
                Textarea::new(&self.paste)
                    .aria_label(t!("add.paste.aria_label").to_string())
                    .on_paste(move |_, _, cx| {
                        weak.update(cx, |this, _| this.pasted = true).ok();
                        false
                    }),
            )
            .child(muted_text(t!("add.paste.hint").to_string(), cx))
            .when_some(self.error.clone(), |this, e| this.child(div().text_sm().text_color(theme.danger).child(e)))
            .child(div().h_px().bg(theme.border))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("pick-torrent")
                            .ghost()
                            .small()
                            .icon(Icon::new(Lucide::FileUp))
                            .label(t!("add.paste.open_file").to_string())
                            .on_click(cx.listener(|this, _, window, cx| this.pick_torrent(window, cx)))
                            .pressable("pick-torrent"),
                    )
                    .child(muted_text(t!("add.paste.or_drop").to_string(), cx))
                    .child(div().flex_1())
                    .child(
                        Button::new("continue")
                            .small()
                            .primary()
                            .child(h_flex().gap_1p5().child(t!("add.paste.continue").to_string()).child(kbd_on("↵", theme.primary_foreground)))
                            .on_click(cx.listener(|this, _, window, cx| this.advance(false, window, cx)))
                            .pressable("continue"),
                    ),
            )
            .into_any_element()
    }

    /// Back button, what was pasted, and the page tabs.
    fn render_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let source = match (&self.torrent, self.links.as_slice()) {
            (Some(t), []) => t.name.clone(),
            (_, [one]) => one.clone(),
            (_, many) => yadm_core::i18n::tn("add.header.links_pasted", many.len() as u64),
        };
        let tabs = Mode::ALL.into_iter().filter(|m| self.available(*m) || *m == self.mode).map(|m| {
            Button::new(SharedString::from(format!("mode-{}", m.id())))
                .small()
                .ghost()
                .selected(m == self.mode)
                .label(m.label())
                .on_click(cx.listener(move |this, _, window, cx| this.set_mode(m, window, cx)))
                .pressable(SharedString::from(format!("mode-{}", m.id())))
        });
        v_flex()
            .gap_2()
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("back")
                            .ghost()
                            .small()
                            .icon(Icon::new(crate::ui::kit::chevron_back()))
                            .tooltip(t!("add.header.back").to_string())
                            .on_click(cx.listener(|this, _, window, cx| this.back(window, cx)))
                            .pressable("back"),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .px_2()
                            .py_1()
                            .rounded(dp(6.))
                            .border_1()
                            .border_color(theme.input)
                            .bg(theme.muted.opacity(0.4))
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .truncate()
                            .child(source),
                    ),
            )
            .child(h_flex().gap_1().children(tabs))
            .into_any_element()
    }

    /// A labelled row of the settings grid.
    fn field(label: impl Into<SharedString>, value: impl IntoElement, cx: &App) -> Div {
        h_flex()
            .gap_3()
            .child(div().w(dp(96.)).flex_none().text_sm().text_color(cx.theme().muted_foreground).child(label.into()))
            .child(div().flex_1().min_w_0().child(value))
    }

    fn render_save_to(&self, label: String, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme().clone();
        Self::field(
            t!("add.field.save_to").to_string(),
            h_flex()
                .gap_2()
                .child(Icon::new(Lucide::Folder).small().text_color(theme.muted_foreground))
                .child(div().flex_1().min_w_0().truncate().text_sm().child(label))
                .when(self.dir.is_some(), |this| {
                    this.child(
                        Button::new("reset-dir")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(Lucide::X))
                            .tooltip(t!("add.save_to.reset").to_string())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.dir = None;
                                cx.notify();
                            }))
                            .pressable("reset-dir"),
                    )
                })
                .child(
                    Button::new("pick-dir")
                        .small()
                        .label(t!("add.save_to.change").to_string())
                        .on_click(cx.listener(|this, _, window, cx| this.pick_dir(window, cx)))
                        .pressable("pick-dir"),
                ),
            cx,
        )
    }

    /// "Save to" for one download: the chosen folder or the category's.
    fn render_single_save_to(&self, cx: &mut Context<Self>) -> Div {
        let settings = AppStore::global(cx).read(cx).settings().clone();
        let dir = self.dir.clone().unwrap_or_else(|| settings.dir_for(self.effective_category(cx)));
        self.render_save_to(crate::platform::tilde_path(&dir), cx)
    }

    fn render_category(&self, cx: &mut Context<Self>) -> Div {
        let current = self.category;
        let label = match current {
            Some(c) => c.label().to_string(),
            None => t!("add.category.auto_detected", category = self.effective_category(cx).label()).into_owned(),
        };
        Self::field(
            t!("add.field.category").to_string(),
            h_flex().child(
                Button::new("pick-category")
                    .small()
                    .icon(Icon::new(current.map(category_icon).unwrap_or(Lucide::Sparkles)))
                    .label(label)
                    .dropdown_menu(move |menu, _, _| {
                        let mut menu = menu.menu_with_check(t!("add.category.auto").to_string(), current.is_none(), Box::new(PickCategory { category: None }));
                        menu = menu.separator();
                        for c in Category::ALL {
                            menu = menu.menu_with_check(c.label().to_string(), current == Some(c), Box::new(PickCategory { category: Some(c.as_str().into()) }));
                        }
                        menu
                    })
                    .pressable("pick-category"),
            ),
            cx,
        )
    }

    fn primary_label(&self) -> String {
        match self.mode {
            Mode::File => t!("add.button.download").into_owned(),
            Mode::Video => match self.video.selected() {
                Some(o) if o.audio_only => t!("add.button.download_audio").into_owned(),
                Some(o) if o.height.is_some() => t!("add.button.download_quality", quality = o.label).into_owned(),
                _ => t!("add.button.download").into_owned(),
            },
            Mode::Torrent => match self.torrent.as_ref().and_then(|t| t.info.as_ref()) {
                Some(i) if i.files.len() > 1 => {
                    let n = self.picked.iter().filter(|p| **p).count();
                    yadm_core::i18n::tn("add.button.download_files", n as u64)
                }
                _ => t!("add.button.download").into_owned(),
            },
            Mode::Batch => t!("add.button.download_count", n = self.rows.iter().filter(|r| r.checked).count()).into_owned(),
        }
    }

    fn render_footer(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let summary = (self.mode == Mode::Batch).then(|| self.batch_summary());
        h_flex()
            .pt_2()
            .gap_2()
            .children(summary.map(|s| muted_text(s, cx)))
            .child(div().flex_1())
            .child(Button::new("cancel").small().ghost().label(t!("add.button.cancel").to_string()).on_click(|_, window, cx| window.close_dialog(cx)).pressable("cancel"))
            .child(
                Button::new("later")
                    .small()
                    .label(t!("add.button.later").to_string())
                    .tooltip(t!("add.button.later_tooltip").to_string())
                    .on_click(cx.listener(|this, _, window, cx| this.submit(true, window, cx)))
                    .pressable("later"),
            )
            .child(
                Button::new("submit")
                    .small()
                    .primary()
                    .child(h_flex().gap_1p5().child(self.primary_label()).child(kbd_on(&shortcut("⌘↵"), theme.primary_foreground)))
                    .on_click(cx.listener(|this, _, window, cx| this.submit(false, window, cx)))
                    .pressable("submit"),
            )
            .into_any_element()
    }
}

impl Render for AddDownload {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let root = v_flex()
            .gap_3()
            .text_start()
            .key_context("AddDownload")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &Submit, window, cx| this.submit(false, window, cx)))
            .on_action(cx.listener(|this, a: &PickCategory, _, cx| {
                this.category = a.category.as_deref().map(Category::parse);
                cx.notify();
            }))
            .on_action(cx.listener(|this, a: &PickQuality, _, cx| {
                this.video.select(a.index);
                cx.notify();
            }))
            .on_action(cx.listener(|this, a: &PickSeedRatio, _, cx| {
                this.seed_ratio = a.percent.map(|p| p as f32 / 100.);
                cx.notify();
            }))
            .on_action(cx.listener(|this, a: &PickBatchQuality, _, cx| {
                this.batch_quality = a.index.min(batch::QUALITIES.len() - 1);
                cx.notify();
            }))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                if let Some(p) = paths.paths().first() {
                    this.load_torrent(&p.clone(), window, cx);
                }
            }));
        if self.pasting {
            return root.child(self.render_paste(cx));
        }
        let page = match self.mode {
            Mode::File => self.render_file(cx),
            Mode::Video => self.render_video(cx),
            Mode::Torrent => self.render_torrent(cx),
            Mode::Batch => self.render_batch(cx),
        };
        root.child(self.render_header(cx))
            .child(page)
            .when_some(self.error.clone(), |this, e| this.child(div().text_sm().text_color(theme.danger).child(e)))
            .child(div().h_px().bg(theme.border))
            .child(self.render_footer(cx))
    }
}

pub fn bind(cx: &mut App) {
    cx.bind_keys([KeyBinding::new(keys("cmd-enter"), Submit, Some("AddDownload"))]);
}

#[cfg(test)]
mod tests {
    use super::parse_links;

    #[test]
    fn parses_pasted_links() {
        assert_eq!(
            parse_links("  https://a/x.zip\n\"https://b/y.iso\",  magnet:?xt=1 <https://c/z>"),
            ["https://a/x.zip", "https://b/y.iso", "magnet:?xt=1", "https://c/z"]
        );
        assert_eq!(parse_links("https://en.wikipedia.org/wiki/Foo_(bar)"), ["https://en.wikipedia.org/wiki/Foo_(bar)"]);
        assert!(parse_links(" \n ").is_empty());
    }
}
