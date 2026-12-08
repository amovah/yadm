//! Full-window settings, Linear style: its own sidebar of sections with a
//! search box, and one page per section in the inset panel.

use super::kit::{section_label, window_drag_area};
use rust_i18n::t;
use std::borrow::Cow;
use crate::actions::{CloseOverlay, FocusSearch};
use crate::store::AppStore;
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::button::{Button, ButtonGroup, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::DropdownMenu as _;
use gpui_kit::component::notification::Notification;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, WindowExt as _, v_flex};
use crate::ui::kit::{Mirror as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use crate::ui::kit::dp;
use super::kit::PressableExt as _;
use yadm_core::schedule::{ScheduleAction, ScheduleRule};
use yadm_core::settings::new_token;
use yadm_core::{BrowserAction, Category, Settings, ThemePref, format};

/// Picks a schedule action for rule `id` (`kind` = limit | pause | window).
#[derive(Clone, PartialEq, Debug, serde::Deserialize, schemars::JsonSchema, Action)]
#[action(namespace = yadm_settings)]
pub struct SetRuleAction {
    pub id: String,
    pub kind: String,
}

/// Picks a video option (`key` = quality | cookies).
#[derive(Clone, PartialEq, Debug, serde::Deserialize, schemars::JsonSchema, Action)]
#[action(namespace = yadm_settings)]
pub struct SetVideoOption {
    pub key: String,
    pub value: Option<String>,
}

/// Picks the UI language: a tag from `i18n::LANGUAGES`, or `None` for the system's.
#[derive(Clone, PartialEq, Debug, serde::Deserialize, schemars::JsonSchema, Action)]
#[action(namespace = yadm_settings)]
pub struct SetLanguage {
    pub language: Option<String>,
}

/// Picks what happens to downloads the browser hands over.
#[derive(Clone, PartialEq, Debug, serde::Deserialize, schemars::JsonSchema, Action)]
#[action(namespace = yadm_settings)]
pub struct SetBrowserAction {
    pub action: String,
}

/// (action, key stored in the action, translation key of its label).
const BROWSER_ACTIONS: [(BrowserAction, &str, &str); 3] = [
    (BrowserAction::Ask, "ask", "settings.browser.action.ask"),
    (BrowserAction::Now, "now", "settings.browser.action.now"),
    (BrowserAction::Later, "later", "settings.browser.action.later"),
];

/// (quality key, translation key of its label).
const QUALITIES: [(&str, &str); 6] = [
    ("best", "settings.video.quality_option.best"),
    ("2160", "settings.video.quality_option.2160"),
    ("1080", "settings.video.quality_option.1080"),
    ("720", "settings.video.quality_option.720"),
    ("480", "settings.video.quality_option.480"),
    ("audio", "settings.video.quality_option.audio"),
];

/// Label of a schedule rule's action.
fn rule_action_label(action: ScheduleAction) -> Cow<'static, str> {
    match action {
        ScheduleAction::Limit { .. } => t!("settings.schedule.action.limit"),
        ScheduleAction::Pause => t!("settings.schedule.action.pause"),
        ScheduleAction::DownloadOnly => t!("settings.schedule.action.window"),
    }
}

const COOKIE_BROWSERS: [(&str, &str); 7] = [
    ("chrome", "Chrome"),
    ("firefox", "Firefox"),
    ("safari", "Safari"),
    ("edge", "Edge"),
    ("brave", "Brave"),
    ("chromium", "Chromium"),
    ("opera", "Opera"),
];

/// Asks the owner to leave settings.
pub enum SettingsEvent {
    Close,
    /// The UI language changed; views holding translated text in state
    /// (input placeholders) rebuild it.
    LanguageChanged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    General,
    Folders,
    Appearance,
    Connections,
    Bandwidth,
    Schedule,
    Browser,
    Clipboard,
    Video,
    Advanced,
}

impl Section {
    /// Sidebar groups, in order (translation key of the heading, sections).
    const GROUPS: [(&'static str, &'static [Section]); 4] = [
        ("settings.group.preferences", &[Section::General, Section::Folders, Section::Appearance]),
        ("settings.group.transfers", &[Section::Connections, Section::Bandwidth, Section::Schedule]),
        ("settings.group.integrations", &[Section::Browser, Section::Clipboard, Section::Video]),
        ("settings.group.system", &[Section::Advanced]),
    ];

    fn all() -> impl Iterator<Item = Section> {
        Self::GROUPS.iter().flat_map(|(_, s)| s.iter().copied())
    }

    /// Stable, untranslated name for element ids.
    fn key(self) -> &'static str {
        match self {
            Section::General => "general",
            Section::Folders => "folders",
            Section::Appearance => "appearance",
            Section::Connections => "connections",
            Section::Bandwidth => "bandwidth",
            Section::Schedule => "schedule",
            Section::Browser => "browser",
            Section::Clipboard => "clipboard",
            Section::Video => "video",
            Section::Advanced => "advanced",
        }
    }

    fn label(self) -> String {
        match self {
            Section::General => t!("settings.section.general"),
            Section::Folders => t!("settings.section.folders"),
            Section::Appearance => t!("settings.section.appearance"),
            Section::Connections => t!("settings.section.connections"),
            Section::Bandwidth => t!("settings.section.bandwidth"),
            Section::Schedule => t!("settings.section.schedule"),
            Section::Browser => t!("settings.section.browser"),
            Section::Clipboard => t!("settings.section.clipboard"),
            Section::Video => t!("settings.section.video"),
            Section::Advanced => t!("settings.section.advanced"),
        }
        .into_owned()
    }

    fn blurb(self) -> Cow<'static, str> {
        match self {
            Section::General => t!("settings.blurb.general"),
            Section::Folders => t!("settings.blurb.folders"),
            Section::Appearance => if crate::platform::IS_MAC {
                t!("settings.blurb.appearance_mac")
            } else if crate::platform::HAS_TRAY {
                t!("settings.blurb.appearance_tray")
            } else {
                t!("settings.blurb.appearance")
            },
            Section::Connections => t!("settings.blurb.connections"),
            Section::Bandwidth => t!("settings.blurb.bandwidth"),
            Section::Schedule => t!("settings.blurb.schedule"),
            Section::Browser => t!("settings.blurb.browser"),
            Section::Clipboard => t!("settings.blurb.clipboard"),
            Section::Video => t!("settings.blurb.video"),
            Section::Advanced => t!("settings.blurb.advanced"),
        }
    }

    fn icon(self) -> Lucide {
        match self {
            Section::General => Lucide::Settings,
            Section::Folders => Lucide::Folder,
            Section::Appearance => Lucide::Palette,
            Section::Connections => Lucide::Network,
            Section::Bandwidth => Lucide::Gauge,
            Section::Schedule => Lucide::CalendarClock,
            Section::Browser => Lucide::Globe,
            Section::Clipboard => Lucide::Clipboard,
            Section::Video => Lucide::Film,
            Section::Advanced => Lucide::SquareTerminal,
        }
    }
}

/// One searchable row of a settings page.
struct Entry {
    /// Lowercased title, description and keywords.
    haystack: String,
    el: AnyElement,
}

struct RuleRow {
    id: String,
    name: Entity<InputState>,
    start: Entity<InputState>,
    end: Entity<InputState>,
    limit: Entity<InputState>,
}

pub struct SettingsView {
    draft: Settings,
    max_concurrent: Entity<InputState>,
    split: Entity<InputState>,
    per_server: Entity<InputState>,
    user_agent: Entity<InputState>,
    proxy: Entity<InputState>,
    max_down: Entity<InputState>,
    max_up: Entity<InputState>,
    seed_ratio: Entity<InputState>,
    port: Entity<InputState>,
    ytdlp_path: Entity<InputState>,
    ffmpeg_path: Entity<InputState>,
    deno_path: Entity<InputState>,
    video_max: Entity<InputState>,
    /// Last seen video tools, to refresh their status when they change.
    tools: yadm_core::video::Tools,
    /// YADM's own update, mirrored to re-render when it changes.
    update: yadm_core::selfupdate::UpdateStatus,
    aria2_options: Entity<TextareaState>,
    rules: Vec<RuleRow>,
    error: Option<String>,
    section: Section,
    search: Entity<InputState>,
    query: String,
    focus: FocusHandle,
    scroll: ScrollHandle,
    _subs: Vec<Subscription>,
}

fn rate_text(v: u64) -> String {
    if v == 0 { String::new() } else { format::bytes(v).replace(' ', "").replace("B", "") }
}

impl SettingsView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let s = AppStore::global(cx).read(cx).settings().clone();
        let mut subs = vec![];
        let input = |value: String, placeholder: &str, window: &mut Window, cx: &mut Context<Self>, subs: &mut Vec<Subscription>| {
            let placeholder = placeholder.to_string();
            let state = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder).default_value(value));
            subs.push(cx.subscribe_in(&state, window, |this, _, ev, window, cx| {
                if matches!(ev, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                    this.commit(window, cx);
                }
            }));
            state
        };
        let max_concurrent = input(s.max_concurrent.to_string(), "1", window, cx, &mut subs);
        let split = input(s.split.to_string(), "8", window, cx, &mut subs);
        let per_server = input(s.max_connections_per_server.to_string(), "8", window, cx, &mut subs);
        let user_agent = input(s.user_agent.clone(), &t!("settings.placeholder.aria2_default"), window, cx, &mut subs);
        let proxy = input(s.proxy.clone(), "http://user:pass@host:port", window, cx, &mut subs);
        let max_down = input(rate_text(s.max_download_limit), &t!("settings.placeholder.unlimited"), window, cx, &mut subs);
        let max_up = input(rate_text(s.max_upload_limit), &t!("settings.placeholder.unlimited"), window, cx, &mut subs);
        let seed_ratio = input(format!("{:.1}", s.seed_ratio), "1.0", window, cx, &mut subs);
        let port = input(s.bridge.port.to_string(), "17863", window, cx, &mut subs);
        let path_text = |p: &Option<std::path::PathBuf>| p.as_ref().map(|p| p.display().to_string()).unwrap_or_default();
        let ytdlp_path = input(path_text(&s.video.ytdlp_path), &t!("settings.placeholder.automatic"), window, cx, &mut subs);
        let ffmpeg_path = input(path_text(&s.video.ffmpeg_path), &t!("settings.placeholder.automatic"), window, cx, &mut subs);
        let deno_path = input(path_text(&s.video.deno_path), &t!("settings.placeholder.automatic"), window, cx, &mut subs);
        let video_max = input(s.video.max_concurrent.to_string(), "2", window, cx, &mut subs);
        let raw: String = s.aria2_options.iter().map(|(k, v)| format!("{k}={v}\n")).collect();
        let aria2_options = cx.new(|cx| TextareaState::new(window, cx).placeholder(t!("settings.placeholder.aria2_options")).default_value(raw));
        subs.push(cx.subscribe_in(&aria2_options, window, |this, _, ev, window, cx| {
            if matches!(ev, InputEvent::Blur) {
                this.commit(window, cx);
            }
        }));
        // Settings can change elsewhere (sidebar speed menu, theme toggle):
        // pick those up so a later commit doesn't revert them.
        subs.push(cx.observe_in(&AppStore::global(cx), window, |this, store, window, cx| {
            let tools = store.read(cx).snapshot().tools.clone();
            if tools != this.tools {
                this.tools = tools;
                cx.notify();
            }
            let update = store.read(cx).update().clone();
            if update != this.update {
                this.update = update;
                cx.notify();
            }
            let new = store.read(cx).settings().clone();
            if new == this.draft {
                return;
            }
            let old = std::mem::replace(&mut this.draft, new.clone());
            if old.max_download_limit != new.max_download_limit {
                this.max_down.update(cx, |s, cx| s.set_value(rate_text(new.max_download_limit), window, cx));
            }
            if old.max_upload_limit != new.max_upload_limit {
                this.max_up.update(cx, |s, cx| s.set_value(rate_text(new.max_upload_limit), window, cx));
            }
            cx.notify();
        }));
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(t!("settings.placeholder.search")));
        subs.push(cx.subscribe_in(&search, window, |this, state, ev, _, cx| {
            if matches!(ev, InputEvent::Change) {
                this.query = state.read(cx).value().trim().to_lowercase();
                this.scroll.set_offset(point(dp(0.), dp(0.)));
                cx.notify();
            }
        }));
        let mut this = Self {
            draft: s,
            max_concurrent,
            split,
            per_server,
            user_agent,
            proxy,
            max_down,
            max_up,
            seed_ratio,
            port,
            ytdlp_path,
            ffmpeg_path,
            deno_path,
            video_max,
            tools: AppStore::global(cx).read(cx).snapshot().tools.clone(),
            update: AppStore::global(cx).read(cx).update().clone(),
            aria2_options,
            rules: vec![],
            error: None,
            section: Section::General,
            search,
            query: String::new(),
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            _subs: subs,
        };
        this.sync_rules(window, cx);
        this
    }

    pub fn section(&self) -> Section {
        self.section
    }

    pub fn select(&mut self, section: Section, window: &mut Window, cx: &mut Context<Self>) {
        self.section = section;
        if !self.query.is_empty() {
            self.search.update(cx, |s, cx| s.set_value("", window, cx));
            self.query.clear();
        }
        self.scroll.set_offset(point(dp(0.), dp(0.)));
        cx.notify();
    }

    /// Creates input rows for schedule rules that don't have them yet.
    fn sync_rules(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rules = self.draft.schedule.clone();
        self.rules.retain(|r| rules.iter().any(|x| x.id == r.id));
        for rule in rules {
            if self.rules.iter().any(|r| r.id == rule.id) {
                continue;
            }
            let mk = |v: String, ph: &str, window: &mut Window, cx: &mut Context<Self>| {
                let ph = ph.to_string();
                let st = cx.new(|cx| InputState::new(window, cx).placeholder(ph).default_value(v));
                let sub = cx.subscribe_in(&st, window, |this, _, ev, window, cx| {
                    if matches!(ev, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                        this.commit(window, cx);
                    }
                });
                (st, sub)
            };
            let limit = match rule.action {
                ScheduleAction::Limit { down, .. } => rate_text(down),
                _ => String::new(),
            };
            let (name, a) = mk(rule.name.clone(), &t!("settings.placeholder.rule_name"), window, cx);
            let (start, b) = mk(rule.start.clone(), "09:00", window, cx);
            let (end, c) = mk(rule.end.clone(), "17:00", window, cx);
            let (limit, d) = mk(limit, &t!("settings.placeholder.rule_limit"), window, cx);
            self._subs.extend([a, b, c, d]);
            self.rules.push(RuleRow { id: rule.id.clone(), name, start, end, limit });
        }
    }

    fn val(e: &Entity<InputState>, cx: &App) -> String {
        e.read(cx).value().trim().to_string()
    }

    /// Reads all text fields into the draft, validates and saves.
    fn commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut s = self.draft.clone();
        let mut errors = vec![];
        let num = |e: &Entity<InputState>, label: &str, min: u32, max: u32, errors: &mut Vec<String>| -> Option<u32> {
            match Self::val(e, cx).parse::<u32>() {
                Ok(v) if (min..=max).contains(&v) => Some(v),
                _ => {
                    errors.push(t!("settings.error.range", label = label, min = min, max = max).into_owned());
                    None
                }
            }
        };
        if let Some(v) = num(&self.max_concurrent, &t!("settings.connections.concurrent"), 1, 50, &mut errors) {
            s.max_concurrent = v;
        }
        if let Some(v) = num(&self.split, &t!("settings.connections.split"), 1, 64, &mut errors) {
            s.split = v;
        }
        if let Some(v) = num(&self.per_server, &t!("settings.connections.per_server"), 1, 16, &mut errors) {
            s.max_connections_per_server = v;
        }
        let rate = |e: &Entity<InputState>, label: &str, errors: &mut Vec<String>| -> Option<u64> {
            let t = Self::val(e, cx);
            if t.is_empty() {
                return Some(0);
            }
            let r = format::parse_rate(&t);
            if r.is_none() {
                errors.push(t!("settings.error.rate", label = label).into_owned());
            }
            r
        };
        if let Some(v) = rate(&self.max_down, &t!("settings.bandwidth.down"), &mut errors) {
            s.max_download_limit = v;
        }
        if let Some(v) = rate(&self.max_up, &t!("settings.bandwidth.up"), &mut errors) {
            s.max_upload_limit = v;
        }
        match Self::val(&self.seed_ratio, cx).parse::<f32>() {
            Ok(v) if v >= 0.0 => s.seed_ratio = v,
            _ => errors.push(t!("settings.error.seed_ratio").into_owned()),
        }
        match Self::val(&self.port, cx).parse::<u16>() {
            Ok(v) if v >= 1024 => s.bridge.port = v,
            _ => errors.push(t!("settings.error.port").into_owned()),
        }
        if let Some(v) = num(&self.video_max, &t!("settings.video.max"), 1, 10, &mut errors) {
            s.video.max_concurrent = v;
        }
        for (field, input, name) in [
            (&mut s.video.ytdlp_path, &self.ytdlp_path, "yt-dlp"),
            (&mut s.video.ffmpeg_path, &self.ffmpeg_path, "ffmpeg"),
            (&mut s.video.deno_path, &self.deno_path, "Deno"),
        ] {
            let t = Self::val(input, cx);
            if t.is_empty() {
                *field = None;
            } else if std::path::Path::new(&t).is_file() {
                *field = Some(t.into());
            } else {
                errors.push(t!("settings.error.no_program", name = name, path = t).into_owned());
            }
        }
        s.user_agent = Self::val(&self.user_agent, cx);
        s.proxy = Self::val(&self.proxy, cx);
        s.aria2_options = self
            .aria2_options
            .read(cx)
            .value()
            .lines()
            .filter_map(|l| {
                let (k, v) = l.split_once('=')?;
                let k = k.trim().trim_start_matches("--");
                (!k.is_empty() && !k.starts_with("rpc")).then(|| (k.to_string(), v.trim().to_string()))
            })
            .collect();
        for row in &self.rules {
            let Some(rule) = s.schedule.iter_mut().find(|r| r.id == row.id) else { continue };
            rule.name = Self::val(&row.name, cx);
            for (field, input) in [(&mut rule.start, &row.start), (&mut rule.end, &row.end)] {
                let t = Self::val(input, cx);
                if chrono::NaiveTime::parse_from_str(&t, "%H:%M").is_ok() {
                    *field = t;
                } else {
                    errors.push(t!("settings.error.time", time = t).into_owned());
                }
            }
            if let ScheduleAction::Limit { down, .. } = &mut rule.action {
                *down = format::parse_rate(&Self::val(&row.limit, cx)).unwrap_or(0);
            }
        }
        self.error = errors.into_iter().next();
        self.save(s, window, cx);
    }

    fn save(&mut self, s: Settings, _window: &mut Window, cx: &mut Context<Self>) {
        let language_changed = s.language != self.draft.language;
        self.draft = s.clone();
        crate::ui::kit::set_ui_scale(s.ui_scale);
        crate::theme::apply(s.theme, cx);
        if language_changed {
            crate::set_language(s.language.as_deref(), cx);
            cx.emit(SettingsEvent::LanguageChanged);
        }
        AppStore::global(cx).update(cx, |store, cx| store.update_settings(s, cx));
        cx.notify();
    }

    fn edit(&mut self, window: &mut Window, cx: &mut Context<Self>, f: impl FnOnce(&mut Settings)) {
        let mut s = self.draft.clone();
        f(&mut s);
        self.save(s, window, cx);
    }

    /// Asks for a folder and stores it with `set`.
    fn pick_dir(&mut self, window: &mut Window, cx: &mut Context<Self>, set: impl FnOnce(&mut Settings, std::path::PathBuf) + 'static) {
        let rx = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some(t!("settings.folders.use_folder").into()) });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(p) = paths.into_iter().next()
            {
                this.update_in(cx, |this, window, cx| this.edit(window, cx, |s| set(s, p))).ok();
            }
        })
        .detach();
    }

    // ---- rendering helpers ------------------------------------------------

    fn card(rows: impl IntoIterator<Item = AnyElement>, cx: &App) -> Div {
        let theme = cx.theme();
        v_flex()
            .rounded(dp(14.))
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .overflow_hidden()
            .children(rows.into_iter().enumerate().map(|(i, r)| {
                div().when(i > 0, |this| this.border_t_1().border_color(theme.border)).child(r)
            }))
    }

    fn row(title: &str, description: Option<&str>, keywords: &str, control: impl IntoElement, cx: &App) -> Entry {
        let theme = cx.theme();
        let haystack = format!("{title} {} {keywords}", description.unwrap_or_default()).to_lowercase();
        let el = h_flex()
            .min_h(dp(72.))
            .px(dp(24.))
            .py(dp(14.))
            .gap(dp(24.))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(dp(4.))
                    .child(div().text_size(dp(16.)).font_weight(FontWeight::SEMIBOLD).child(title.to_string()))
                    .when_some(description, |this, d| this.child(div().text_size(dp(14.)).line_height(rems(1.4)).text_color(theme.muted_foreground).child(d.to_string()))),
            )
            .child(control)
            .into_any_element();
        Entry { haystack, el }
    }

    fn switch(&self, id: &'static str, checked: bool, cx: &mut Context<Self>, f: fn(&mut Settings, bool)) -> Switch {
        Switch::new(id).large().checked(checked).on_change(cx.listener(move |this, v: &bool, window, cx| {
            let v = *v;
            this.edit(window, cx, |s| f(s, v));
        }))
    }

    fn render_rule(&self, rule: &ScheduleRule, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let Some(row) = self.rules.iter().find(|r| r.id == rule.id) else { return div().into_any_element() };
        let id = rule.id.clone();
        let days = [
            t!("settings.schedule.day.mon"),
            t!("settings.schedule.day.tue"),
            t!("settings.schedule.day.wed"),
            t!("settings.schedule.day.thu"),
            t!("settings.schedule.day.fri"),
            t!("settings.schedule.day.sat"),
            t!("settings.schedule.day.sun"),
        ];
        let action = rule.action;
        let kind_label = rule_action_label(action);
        let menu_id = id.clone();
        v_flex()
            .px_4()
            .py_3()
            .gap_2()
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Switch::new(ElementId::Name(format!("rule-on-{id}").into())).checked(rule.enabled).on_change(cx.listener({
                            let id = id.clone();
                            move |this, v: &bool, window, cx| {
                                let v = *v;
                                this.edit(window, cx, |s| {
                                    if let Some(r) = s.schedule.iter_mut().find(|r| r.id == id) {
                                        r.enabled = v;
                                    }
                                })
                            }
                        })),
                    )
                    .child(div().flex_1().child(Input::new(&row.name)))
                    .child(
                        Button::new(ElementId::Name(format!("rule-kind-{id}").into()))
                            
                            .label(kind_label)
                            .dropdown_menu(move |menu, _, _| {
                                let mk = |k: &str| Box::new(SetRuleAction { id: menu_id.clone(), kind: k.into() });
                                menu.menu_with_check(t!("settings.schedule.action.limit"), matches!(action, ScheduleAction::Limit { .. }), mk("limit"))
                                    .menu_with_check(t!("settings.schedule.action.pause"), action == ScheduleAction::Pause, mk("pause"))
                                    .menu_with_check(t!("settings.schedule.action.window_long"), action == ScheduleAction::DownloadOnly, mk("window"))
                            }).pressable(ElementId::Name(format!("rule-kind-{id}").into())),
                    )
                    .child(Button::new(ElementId::Name(format!("rule-del-{id}").into())).ghost().icon(Icon::new(Lucide::Trash)).on_click(
                        cx.listener({
                            let id = id.clone();
                            move |this, _, window, cx| {
                                this.edit(window, cx, |s| s.schedule.retain(|r| r.id != id));
                                this.sync_rules(window, cx);
                            }
                        }),
                    ).pressable(ElementId::Name(format!("rule-del-{id}").into()))),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(ButtonGroup::new(ElementId::Name(format!("rule-days-{id}").into())).outline().multiple(true).children(
                        days.into_iter().enumerate().map(|(i, d)| {
                            Button::new(ElementId::Name(format!("rule-day-{id}-{i}").into())).label(d).selected(rule.days[i])
                        }),
                    ).on_click(cx.listener({
                        let id = id.clone();
                        move |this, selected: &Vec<usize>, window, cx| {
                            let selected = selected.clone();
                            this.edit(window, cx, |s| {
                                if let Some(r) = s.schedule.iter_mut().find(|r| r.id == id) {
                                    r.days = std::array::from_fn(|i| selected.contains(&i));
                                }
                            })
                        }
                    })))
                    .child(div().w(dp(72.)).child(Input::new(&row.start)))
                    .child(div().text_color(theme.muted_foreground).child(t!("settings.schedule.to")))
                    .child(div().w(dp(72.)).child(Input::new(&row.end)))
                    .when(matches!(action, ScheduleAction::Limit { .. }), |this| {
                        this.child(div().text_color(theme.muted_foreground).child(t!("settings.schedule.max")))
                            .child(div().w(dp(100.)).child(Input::new(&row.limit)))
                    }),
            )
            .into_any_element()
    }
}

impl SettingsView {
    /// The rows of one section.
    fn entries(&self, section: Section, cx: &mut Context<Self>) -> Vec<Entry> {
        let theme = cx.theme().clone();
        let s = &self.draft;
        let narrow = |e: &Entity<InputState>| div().w(dp(120.)).child(Input::new(e));
        let wide = |e: &Entity<InputState>| div().w(dp(260.)).child(Input::new(e));
        match section {
            Section::Folders => {
                let dir = crate::platform::tilde_path(&s.download_dir);
                let mut rows = vec![
                    Self::row(
                        &t!("settings.folders.download_dir"),
                        Some(&dir),
                        "location path directory save",
                        Button::new("pick-download-dir")
                            
                            .label(t!("settings.folders.change"))
                            .on_click(cx.listener(|this, _, window, cx| this.pick_dir(window, cx, |s, p| s.download_dir = p)))
                            .pressable("pick-download-dir"),
                        cx,
                    ),
                    Self::row(&t!("settings.folders.category_folders"), Some(&t!("settings.folders.category_folders_desc")), "organize sort store subfolder", self.switch("category-folders", s.category_folders, cx, |s, v| s.category_folders = v), cx),
                ];
                for c in Category::ALL {
                    let custom = s.category_dirs.contains_key(&c);
                    let path = crate::platform::tilde_path(&s.dir_for(c));
                    let description = if custom { path } else { t!("settings.folders.default_path", path = path).into_owned() };
                    let change_id = ElementId::Name(format!("pick-dir-{}", c.as_str()).into());
                    let reset_id = ElementId::Name(format!("reset-dir-{}", c.as_str()).into());
                    let control = h_flex()
                        .gap_1()
                        .when(custom, |this| {
                            this.child(
                                Button::new(reset_id.clone())
                                    .ghost()
                                    
                                    .label(t!("settings.folders.reset"))
                                    .on_click(cx.listener(move |this, _, window, cx| this.edit(window, cx, |s| {
                                        s.category_dirs.remove(&c);
                                    })))
                                    .pressable(reset_id),
                            )
                        })
                        .child(
                            Button::new(change_id.clone())
                                
                                .label(t!("settings.folders.change"))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.pick_dir(window, cx, move |s, p| {
                                        s.category_dirs.insert(c, p);
                                    })
                                }))
                                .pressable(change_id),
                        );
                    let keywords = format!("folder location path directory {} category", c.as_str());
                    rows.push(Self::row(&c.label(), Some(&description), &keywords, control, cx));
                }
                rows
            }
            Section::General => {
                let mut rows = vec![
                    Self::row(
                        &t!("settings.general.notify_add"),
                        Some(&t!("settings.general.notify_add_desc")),
                        "notification alert system add added queue browser",
                        self.switch("notify-add", s.notify_on_add, cx, |s, v| s.notify_on_add = v),
                        cx,
                    ),
                    Self::row(
                        &t!("settings.general.notify_start"),
                        None,
                        "notification alert system start started downloading",
                        self.switch("notify-start", s.notify_on_start, cx, |s, v| s.notify_on_start = v),
                        cx,
                    ),
                    Self::row(&t!("settings.general.notify_complete"), None, "notification alert system complete", self.switch("notify", s.notify_on_complete, cx, |s, v| s.notify_on_complete = v), cx),
                ];
                // Without a tray there's no way back to a closed window, so closing quits.
                if crate::platform::HAS_TRAY {
                    rows.push(Self::row(&t!("settings.general.close_to_tray"), None, "background quit close tray", self.switch("close-to-tray", s.close_to_tray, cx, |s, v| s.close_to_tray = v), cx));
                }
                if crate::platform::HAS_AUTOSTART {
                    let description = if crate::platform::IS_MAC {
                        t!("settings.general.login_desc_mac")
                    } else {
                        t!("settings.general.login_desc_tray")
                    };
                    // Change the OS login item first; the switch only flips if that worked.
                    let login = Switch::new("launch-at-login").checked(s.launch_at_login).on_change(cx.listener(|this, v: &bool, window, cx| {
                        let v = *v;
                        match crate::autostart::set(v) {
                            Ok(()) => this.edit(window, cx, |s| s.launch_at_login = v),
                            Err(e) => {
                                this.error = Some(t!("settings.error.login_item", error = format!("{e:#}")).into_owned());
                                cx.notify();
                            }
                        }
                    }));
                    rows.push(Self::row(&t!("settings.general.login"), Some(&description), "startup boot login autostart launch", login, cx));
                }
                rows.push(Self::row(
                    &t!("settings.general.check_updates"),
                    Some(&t!("settings.general.check_updates_desc")),
                    "update upgrade version new release",
                    self.switch("check-updates", s.check_for_updates, cx, |s, v| s.check_for_updates = v),
                    cx,
                ));
                rows
            }
            Section::Appearance => {
                let theme_picker = ButtonGroup::new("theme-pref")
                    
                    .outline()
                    .child(Button::new("theme-system").icon(Icon::new(Lucide::Monitor)).label(t!("settings.appearance.theme_system")).selected(s.theme == ThemePref::System))
                    .child(Button::new("theme-light").icon(Icon::new(Lucide::Sun)).label(t!("settings.appearance.theme_light")).selected(s.theme == ThemePref::Light))
                    .child(Button::new("theme-dark").icon(Icon::new(Lucide::Moon)).label(t!("settings.appearance.theme_dark")).selected(s.theme == ThemePref::Dark))
                    .on_click(cx.listener(|this, ix: &Vec<usize>, window, cx| {
                        let pref = match ix.first() {
                            Some(1) => ThemePref::Light,
                            Some(2) => ThemePref::Dark,
                            _ => ThemePref::System,
                        };
                        this.edit(window, cx, |s| s.theme = pref);
                    }));
                const SIZES: [(Option<f32>, &str); 6] = [(None, "Auto"), (Some(0.9), "90%"), (Some(1.0), "100%"), (Some(1.1), "110%"), (Some(1.25), "125%"), (Some(1.5), "150%")];
                let size_picker = SIZES
                    .iter()
                    .enumerate()
                    .fold(ButtonGroup::new("ui-scale").outline(), |group, (i, (v, label))| {
                        let label = if v.is_none() { t!("settings.appearance.size_auto").into_owned() } else { label.to_string() };
                        group.child(Button::new(("ui-scale", i)).label(label).selected(s.ui_scale == *v))
                    })
                    .on_click(cx.listener(|this, ix: &Vec<usize>, window, cx| {
                        let v = ix.first().and_then(|i| SIZES.get(*i)).and_then(|(v, _)| *v);
                        this.edit(window, cx, |s| s.ui_scale = v);
                    }));
                let auto = t!("settings.appearance.size_desc", percent = format!("{:.0}", crate::platform::system_ui_scale() * 100.)).into_owned();
                let language = s.language.clone();
                let system = yadm_core::i18n::native_name(yadm_core::i18n::system());
                let system_label = t!("settings.appearance.language_system", name = system).into_owned();
                let language_label = match &language {
                    Some(tag) => yadm_core::i18n::native_name(tag).to_string(),
                    None => system_label.clone(),
                };
                let language_picker = Button::new("language").label(language_label).dropdown_menu(move |menu, _, _| {
                    let menu = menu.menu_with_check(system_label.clone(), language.is_none(), Box::new(SetLanguage { language: None })).separator();
                    yadm_core::i18n::LANGUAGES.iter().fold(menu, |menu, (tag, name)| {
                        menu.menu_with_check(*name, language.as_deref() == Some(*tag), Box::new(SetLanguage { language: Some((*tag).into()) }))
                    })
                }).pressable("language");
                let mut rows = vec![
                    // English keywords too, so someone stuck in a language they can't read still finds it.
                    Self::row(&t!("settings.appearance.language"), Some(&t!("settings.appearance.language_desc")), "language translation locale idioma sprache язык 语言 زبان لغة", language_picker, cx),
                    Self::row(&t!("settings.appearance.theme"), Some(&t!("settings.appearance.theme_desc")), "appearance dark mode light mode color", theme_picker, cx),
                    Self::row(&t!("settings.appearance.size"), Some(&auto), "scale zoom font text size bigger smaller dpi", size_picker, cx),
                ];
                if crate::platform::HAS_TRAY {
                    rows.push(Self::row(&if crate::platform::IS_MAC { t!("settings.appearance.tray_mac") } else { t!("settings.appearance.tray") }, Some(&t!("settings.appearance.tray_desc")), "tray status icon", self.switch("show-tray", s.show_tray, cx, |s, v| s.show_tray = v), cx));
                }
                rows
            }
            Section::Connections => vec![
                Self::row(&t!("settings.connections.concurrent"), Some(&t!("settings.connections.concurrent_desc")), "parallel simultaneous max", narrow(&self.max_concurrent), cx),
                Self::row(&t!("settings.connections.split"), Some(&t!("settings.connections.split_desc")), "split segments threads", narrow(&self.split), cx),
                Self::row(&t!("settings.connections.per_server"), None, "max host", narrow(&self.per_server), cx),
                Self::row(&t!("settings.connections.user_agent"), None, "browser header ua", wide(&self.user_agent), cx),
                Self::row(&t!("settings.connections.proxy"), Some(&t!("settings.connections.proxy_desc")), "http socks network", wide(&self.proxy), cx),
            ],
            Section::Bandwidth => vec![
                Self::row(&t!("settings.bandwidth.down"), Some(&t!("settings.bandwidth.down_desc")), "speed rate throttle cap", narrow(&self.max_down), cx),
                Self::row(&t!("settings.bandwidth.up"), Some(&t!("settings.bandwidth.up_desc")), "speed rate throttle cap", narrow(&self.max_up), cx),
                Self::row(&t!("settings.bandwidth.seed_ratio"), Some(&t!("settings.bandwidth.seed_ratio_desc")), "torrent bittorrent", narrow(&self.seed_ratio), cx),
            ],
            Section::Schedule => {
                let mut rows: Vec<Entry> = s
                    .schedule
                    .iter()
                    .map(|r| Entry {
                        haystack: format!("{} {} schedule rule time {}", r.name, rule_action_label(r.action), r.action.label()).to_lowercase(),
                        el: self.render_rule(r, cx),
                    })
                    .collect();
                rows.push(Entry {
                    haystack: format!("{} add rule schedule time limit pause window", t!("settings.schedule.add_rule")).to_lowercase(),
                    el: h_flex()
                        .px_4()
                        .py_2()
                        .child(Button::new("add-rule").ghost().icon(Icon::new(Lucide::Plus)).label(t!("settings.schedule.add_rule")).on_click(cx.listener(|this, _, window, cx| {
                            this.edit(window, cx, |s| s.schedule.push(ScheduleRule::new(t!("settings.schedule.default_name").into_owned(), ScheduleAction::Limit { down: 512 * 1024, up: 0 })));
                            this.sync_rules(window, cx);
                        })).pressable("add-rule"))
                        .into_any_element(),
                });
                rows
            }
            Section::Browser => {
                let token = s.bridge.token.clone();
                let on_download = s.bridge.on_download;
                let on_download_label = t!(BROWSER_ACTIONS.iter().find(|(a, ..)| *a == on_download).map_or("settings.browser.action.ask", |(.., l)| *l));
                let ext_dir = crate::platform::extension_dir();
                vec![
                    Self::row(&t!("settings.browser.catch"), Some(&t!("settings.browser.catch_desc")), "bridge chrome firefox intercept", self.switch("bridge", s.bridge.enabled, cx, |s, v| s.bridge.enabled = v), cx),
                    Self::row(
                        &t!("settings.browser.on_download"),
                        Some(&match on_download {
                            BrowserAction::Ask => t!("settings.browser.on_download_ask"),
                            BrowserAction::Now => t!("settings.browser.on_download_now"),
                            BrowserAction::Later => t!("settings.browser.on_download_later"),
                        }),
                        "auto start confirm ask now later queue background silent quick",
                        Button::new("bridge-action")
                            
                            .label(on_download_label)
                            .dropdown_menu(move |menu, _, _| {
                                BROWSER_ACTIONS.iter().fold(menu, |menu, (a, key, label)| {
                                    menu.menu_with_check(t!(*label), on_download == *a, Box::new(SetBrowserAction { action: (*key).into() }))
                                })
                            })
                            .pressable("bridge-action"),
                        cx,
                    ),
                    Self::row(&t!("settings.browser.port"), None, "bridge extension network", narrow(&self.port), cx),
                    Self::row(
                        &t!("settings.browser.token"),
                        Some(&t!("settings.browser.token_desc")),
                        "extension secret key",
                        h_flex()
                            .gap_1()
                            .child(div().px_2().py_1().rounded(dp(4.)).bg(theme.muted).font_family(theme.mono_font_family.clone()).text_xs().child(token.clone()))
                            .child(Button::new("copy-token").ghost().icon(Icon::new(Lucide::Copy)).tooltip(t!("settings.browser.copy")).on_click(move |_, window, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(token.clone()));
                                window.push_notification(Notification::info(t!("settings.browser.token_copied")), cx);
                            }).pressable("copy-token"))
                            .child(Button::new("regen-token").ghost().icon(Icon::new(Lucide::RefreshCw)).tooltip(t!("settings.browser.new_token")).on_click(
                                cx.listener(|this, _, window, cx| this.edit(window, cx, |s| s.bridge.token = new_token())),
                            ).pressable("regen-token")),
                        cx,
                    ),
                    Self::row(
                        &t!("settings.browser.install"),
                        Some(&t!("settings.browser.install_desc")),
                        "chrome setup",
                        Button::new("reveal-ext").label(t!("settings.browser.show_folder")).on_click(move |_, _, cx| cx.reveal_path(&ext_dir)).pressable("reveal-ext"),
                        cx,
                    ),
                ]
            }
            Section::Clipboard => vec![Self::row(
                &t!("settings.clipboard.monitor"),
                Some(&t!("settings.clipboard.monitor_desc")),
                "monitor paste url magnet",
                self.switch("clipboard", s.clipboard_monitor, cx, |s, v| s.clipboard_monitor = v),
                cx,
            )],
            Section::Video => {
                let tools = AppStore::global(cx).read(cx).snapshot().tools.clone();
                let found = |p: &Option<std::path::PathBuf>, missing: &str| match p {
                    Some(p) => t!("settings.video.using", path = crate::platform::tilde_path(p)).into_owned(),
                    None => missing.to_string(),
                };
                let ytdlp_status = match (&tools.ytdlp, &tools.ytdlp_version) {
                    (Some(p), Some(v)) => format!("{v} · {}", crate::platform::tilde_path(p)),
                    (p, _) => found(p, &t!("settings.video.ytdlp_missing")),
                };
                let ffmpeg_status = found(&tools.ffmpeg, &t!("settings.video.ffmpeg_missing"));
                let deno_status = found(&tools.deno, &t!("settings.video.deno_missing"));
                let quality = s.video.default_quality.clone();
                let quality_label = t!(QUALITIES.iter().find(|(k, _)| *k == quality).map_or("settings.video.quality_option.1080", |(_, l)| *l));
                let cookies = s.video.cookies_from_browser.clone();
                let cookies_label = cookies
                    .as_deref()
                    .and_then(|c| COOKIE_BROWSERS.iter().find(|(k, _)| *k == c))
                    .map_or_else(|| t!("settings.video.cookies_none"), |(_, l)| Cow::Borrowed(*l));
                let has_ytdlp = tools.ytdlp.is_some();
                vec![
                    Self::row(
                        &t!("settings.video.quality"),
                        Some(&t!("settings.video.quality_desc")),
                        "resolution 1080p 4k youtube format",
                        Button::new("video-quality").label(quality_label).dropdown_menu(move |menu, _, _| {
                            QUALITIES.iter().fold(menu, |menu, (k, l)| {
                                menu.menu_with_check(t!(*l), quality == *k, Box::new(SetVideoOption { key: "quality".into(), value: Some((*k).into()) }))
                            })
                        }).pressable("video-quality"),
                        cx,
                    ),
                    Self::row(
                        &t!("settings.video.cookies"),
                        Some(&t!("settings.video.cookies_desc")),
                        "login account browser cookies age restricted members",
                        Button::new("video-cookies").label(cookies_label).dropdown_menu(move |menu, _, _| {
                            let menu = menu
                                .menu_with_check(t!("settings.video.cookies_none"), cookies.is_none(), Box::new(SetVideoOption { key: "cookies".into(), value: None }))
                                .separator();
                            COOKIE_BROWSERS.iter().fold(menu, |menu, (k, l)| {
                                menu.menu_with_check(*l, cookies.as_deref() == Some(*k), Box::new(SetVideoOption { key: "cookies".into(), value: Some((*k).into()) }))
                            })
                        }).pressable("video-cookies"),
                        cx,
                    ),
                    Self::row(&t!("settings.video.max"), Some(&t!("settings.video.max_desc")), "parallel concurrent simultaneous", narrow(&self.video_max), cx),
                    Self::row(
                        "yt-dlp",
                        Some(&ytdlp_status),
                        "youtube downloader path program version",
                        h_flex()
                            .gap_1()
                            .child(wide(&self.ytdlp_path))
                            .child(
                                Button::new("update-ytdlp")
                                    
                                    .icon(Icon::new(Lucide::RefreshCw))
                                    .label(t!("settings.video.update"))
                                    .tooltip(t!("settings.video.update_tooltip"))
                                    .disabled(!has_ytdlp)
                                    .on_click(|_, _, cx| AppStore::global(cx).read(cx).send(yadm_core::Command::UpdateYtdlp))
                                    .pressable("update-ytdlp"),
                            ),
                        cx,
                    ),
                    Self::row("ffmpeg", Some(&ffmpeg_status), "merge convert mp3 path program", wide(&self.ffmpeg_path), cx),
                    Self::row("Deno", Some(&deno_status), "javascript runtime youtube path program", wide(&self.deno_path), cx),
                ]
            }
            Section::Advanced => {
                let data_dir = yadm_core::Paths::system().data_dir;
                let log = yadm_core::Paths::system().engine_dir().join("aria2.log");
                vec![
                    self.version_row(cx),
                    Entry {
                        haystack: format!("{} {} aria2 options engine global min-split-size advanced", t!("settings.advanced.aria2_options"), t!("settings.advanced.aria2_options_desc")).to_lowercase(),
                        el: v_flex()
                            .px_4()
                            .py_3()
                            .gap_2()
                            .child(div().text_sm().child(t!("settings.advanced.aria2_options").into_owned()))
                            .child(div().text_xs().text_color(theme.muted_foreground).child(t!("settings.advanced.aria2_options_desc").into_owned()))
                            .child(Textarea::new(&self.aria2_options).h(dp(90.)))
                            .into_any_element(),
                    },
                    Self::row(
                        &t!("settings.advanced.engine_files"),
                        None,
                        "log data folder debug",
                        h_flex()
                            .gap_1()
                            .child(Button::new("open-log").label(t!("settings.advanced.engine_log")).on_click(move |_, _, cx| cx.open_with_system(&log)).pressable("open-log"))
                            .child(Button::new("open-data").label(t!("settings.advanced.data_folder")).on_click(move |_, _, cx| cx.reveal_path(&data_dir)).pressable("open-data")),
                        cx,
                    ),
                ]
            }
        }
    }

    /// The running version, the update's state, and buttons to check, install or skip.
    fn version_row(&self, cx: &mut Context<Self>) -> Entry {
        use crate::update::{self, Next};
        use yadm_core::selfupdate::{UpdateCommand, UpdateStatus, VERSION};
        let status = self.update.clone();
        let mut description = t!("update.version", version = VERSION).into_owned();
        if let Some(text) = update::status_text(&status) {
            description = format!("{description} · {text}");
        }
        let busy = matches!(status, UpdateStatus::Checking | UpdateStatus::Downloading { .. });
        let next = update::next(&status);
        // Also for a failed download, which may keep failing.
        let page = update::release_page(&status).filter(|_| !matches!(next, Some(Next::OpenPage(_)))).map(str::to_owned);
        let control = h_flex()
            .gap_1()
            .when_some(page, |this, url| {
                this.child(
                    Button::new("update-page")
                        .ghost()
                        .label(t!("update.release_page"))
                        .on_click(move |_, _, cx| cx.open_url(&url))
                        .pressable("update-page"),
                )
            })
            .when(matches!(status, UpdateStatus::Available { .. }), |this| {
                this.child(
                    Button::new("update-skip")
                        .ghost()
                        .label(t!("update.skip"))
                        .on_click(|_, _, cx| update::send(UpdateCommand::Skip, cx))
                        .pressable("update-skip"),
                )
            })
            .child(
                Button::new("update-check")
                    .icon(Icon::new(Lucide::RefreshCw))
                    .label(t!("update.check_now"))
                    .disabled(busy)
                    .on_click(|_, _, cx| update::send(UpdateCommand::Check { manual: true }, cx))
                    .pressable("update-check"),
            )
            .when_some(next, |this, next| {
                let primary = !matches!(next, Next::OpenPage(_));
                this.child(
                    Button::new("update-act")
                        .when(primary, |b| b.primary())
                        .label(update::label(&next))
                        .on_click(|_, window, cx| update::act(window, cx))
                        .pressable("update-act"),
                )
            });
        Self::row(&t!("settings.advanced.version"), Some(&description), "update upgrade version release about check", control, cx)
    }

    /// Entries of `section` matching the current query (all when it's empty).
    fn matching(&self, section: Section, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let q = self.query.clone();
        let section_hit = section.label().to_lowercase().contains(&q);
        self.entries(section, cx)
            .into_iter()
            .filter(|e| q.is_empty() || section_hit || e.haystack.contains(&q))
            .map(|e| e.el)
            .collect()
    }

    fn match_count(&self, section: Section, cx: &mut Context<Self>) -> usize {
        let q = &self.query;
        if section.label().to_lowercase().contains(q.as_str()) {
            return self.entries(section, cx).len();
        }
        self.entries(section, cx).iter().filter(|e| e.haystack.contains(q.as_str())).count()
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let searching = !self.query.is_empty();

        let back = h_flex()
            .id("settings-back")
            .mx(dp(14.))
            .h(dp(40.))
            .px(dp(12.))
            .gap_2()
            .rounded(dp(10.))
            .text_size(dp(15.))
            .cursor_pointer()
            .text_color(theme.muted_foreground)
            .hover(|this| this.bg(theme.sidebar_accent).text_color(theme.foreground))
            .child(Icon::new(crate::ui::kit::chevron_back()).small())
            .child(t!("settings.back").into_owned())
            .on_click(cx.listener(|_, _, _, cx| cx.emit(SettingsEvent::Close)))
            .pressable("settings-back");

        let search = div().px(dp(14.)).pt(dp(8.)).child(
            Input::new(&self.search)
                
                .prefix(Icon::new(Lucide::Search).xsmall().text_color(theme.muted_foreground))
                .cleanable(true),
        );

        let mut groups = v_flex().px(dp(14.)).pb(dp(14.)).gap(dp(2.));
        for (label, sections) in Section::GROUPS {
            groups = groups.child(
                div()
                    .px(dp(12.))
                    .pt(dp(20.))
                    .pb(dp(6.))
                    .text_size(dp(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.muted_foreground)
                    .child(t!(label).to_uppercase()),
            );
            for &section in sections {
                let hits = if searching { self.match_count(section, cx) } else { 0 };
                let active = !searching && self.section == section;
                let dim = searching && hits == 0;
                groups = groups.child(
                    h_flex()
                        .id(ElementId::Name(format!("settings-nav-{}", section.key()).into()))
                        .h(dp(42.))
                        .px(dp(12.))
                        .gap(dp(10.))
                        .rounded(dp(10.))
                        .border_1()
                        .border_color(if active { theme.border } else { transparent_black() })
                        .cursor_pointer()
                        .text_size(dp(15.))
                        .text_color(if active { theme.sidebar_accent_foreground } else { theme.sidebar_foreground })
                        .when(active, |this| this.bg(theme.sidebar_accent).font_weight(FontWeight::SEMIBOLD))
                        .when(dim, |this| this.opacity(0.45))
                        .hover(|this| this.bg(theme.sidebar_accent))
                        .child(Icon::new(section.icon()).small().text_color(theme.muted_foreground))
                        .child(div().flex_1().truncate().child(section.label()))
                        .when(searching && hits > 0, |this| this.child(div().text_xs().text_color(theme.muted_foreground).child(hits.to_string())))
                        .on_click(cx.listener(move |this, _, window, cx| this.select(section, window, cx)))
                        .pressable(ElementId::Name(format!("settings-nav-{}", section.key()).into())),
                );
            }
        }

        v_flex()
            .w(dp(260.))
            .h_full()
            .flex_shrink_0()
            .bg(theme.sidebar)
            .child(window_drag_area("settings-titlebar"))
            .child(back)
            .child(search)
            .child(div().id("settings-nav-scroll").flex_1().overflow_y_scroll().child(groups))
            .into_any_element()
    }

    fn render_page(&self, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme().clone();
        let column = v_flex().w_full().max_w(dp(780.)).mx_auto().px(dp(44.)).pt(dp(36.)).pb(dp(36.)).when_some(self.error.clone(), |this, e| {
            this.child(div().mb_6().p_2().rounded(dp(6.)).bg(theme.danger.opacity(0.1)).text_sm().text_color(theme.danger).child(e))
        });

        if self.query.is_empty() {
            let section = self.section;
            let rows = self.matching(section, cx);
            return column
                .child(div().text_size(dp(30.)).font_weight(FontWeight::BOLD).child(section.label()))
                .child(div().mt(dp(6.)).mb(dp(28.)).text_size(dp(15.)).text_color(theme.muted_foreground).child(section.blurb().into_owned()))
                .child(Self::card(rows, cx));
        }

        let results: Vec<(Section, Vec<AnyElement>)> =
            Section::all().map(|s| (s, self.matching(s, cx))).filter(|(_, rows)| !rows.is_empty()).collect();
        let total: usize = results.iter().map(|(_, r)| r.len()).sum();
        let raw_query = self.search.read(cx).value().trim().to_string();
        let column = column.child(div().text_size(dp(30.)).font_weight(FontWeight::BOLD).child(t!("settings.search.title").into_owned())).child(
            div().mt(dp(6.)).mb(dp(28.)).text_size(dp(15.)).text_color(theme.muted_foreground).child(match total {
                0 => t!("settings.search.none", query = raw_query).into_owned(),
                n => yadm_core::i18n::tn("settings.search.results", n as u64).replace("%{query}", &raw_query),
            }),
        );
        column.child(v_flex().gap_8().children(results.into_iter().map(|(section, rows)| {
            v_flex()
                .gap_2()
                .child(
                    h_flex()
                        .id(ElementId::Name(format!("settings-result-{}", section.key()).into()))
                        .gap_1p5()
                        .cursor_pointer()
                        .child(Icon::new(section.icon()).xsmall().text_color(theme.muted_foreground))
                        .child(section_label(section.label(), cx))
                        .on_click(cx.listener(move |this, _, window, cx| this.select(section, window, cx))),
                )
                .child(Self::card(rows, cx))
        })))
    }
}

impl EventEmitter<SettingsEvent> for SettingsView {}

impl Focusable for SettingsView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for SettingsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        h_flex()
            .key_context("Settings")
            .track_focus(&self.focus)
            .size_full()
            .on_action(cx.listener(|this, a: &SetVideoOption, window, cx| {
                let a = a.clone();
                this.edit(window, cx, |s| match a.key.as_str() {
                    "quality" => s.video.default_quality = a.value.unwrap_or_else(|| "1080".into()),
                    _ => s.video.cookies_from_browser = a.value,
                });
            }))
            .on_action(cx.listener(|this, a: &SetLanguage, window, cx| {
                let language = a.language.clone();
                this.edit(window, cx, |s| s.language = language);
            }))
            .on_action(cx.listener(|this, a: &SetBrowserAction, window, cx| {
                if let Some((action, ..)) = BROWSER_ACTIONS.iter().find(|(_, k, _)| *k == a.action) {
                    let action = *action;
                    this.edit(window, cx, |s| s.bridge.on_download = action);
                }
            }))
            .on_action(cx.listener(|this, a: &SetRuleAction, window, cx| {
                let id = a.id.clone();
                let kind = a.kind.clone();
                this.edit(window, cx, |s| {
                    if let Some(r) = s.schedule.iter_mut().find(|r| r.id == id) {
                        r.action = match kind.as_str() {
                            "pause" => ScheduleAction::Pause,
                            "window" => ScheduleAction::DownloadOnly,
                            _ => ScheduleAction::Limit { down: 512 * 1024, up: 0 },
                        };
                    }
                });
            }))
            .on_action(cx.listener(|this, _: &FocusSearch, window, cx| this.search.update(cx, |s, cx| s.focus(window, cx))))
            .on_action(cx.listener(|this, _: &CloseOverlay, window, cx| {
                if this.query.is_empty() {
                    cx.emit(SettingsEvent::Close);
                } else {
                    this.search.update(cx, |s, cx| s.set_value("", window, cx));
                    this.query.clear();
                    this.focus.focus(window, cx);
                    cx.notify();
                }
            }))
            .child(self.render_sidebar(cx))
            .child(
                div().flex_1().min_w_0().h_full().py(dp(12.)).pe(dp(12.)).child(
                    div()
                        .id("settings-scroll")
                        .size_full()
                        .rounded(dp(16.))
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.background)
                        .overflow_y_scroll()
                        .track_scroll(&self.scroll)
                        .child(self.render_page(cx)),
                ),
            )
    }
}
