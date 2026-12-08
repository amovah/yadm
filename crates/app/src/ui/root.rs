//! The main window: sidebar, list (or settings), and the detail panel.

use crate::actions::*;
use crate::store::{AppStore, StoreEvent};
use crate::ui::add::AddDownload;
use crate::ui::settings::{SettingsEvent, SettingsView};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{ActiveTheme as _, WindowExt as _, v_flex};
use crate::ui::kit::{Mirror as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use crate::ui::kit::dp;
use rust_i18n::t;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::time::{Duration, Instant};
use yadm_core::{AddRequest, Category, Command, Download, State, ToastKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Nav {
    All,
    State(State),
    Category(Category),
    Settings,
}

impl Nav {
    pub fn title(self) -> SharedString {
        match self {
            Nav::All => t!("nav.all").to_string().into(),
            Nav::State(State::Active) => t!("nav.downloading").to_string().into(),
            Nav::State(s) => s.label().to_string().into(),
            Nav::Category(c) => c.label().to_string().into(),
            Nav::Settings => t!("nav.settings").to_string().into(),
        }
    }

    pub fn matches(self, d: &Download) -> bool {
        match self {
            Nav::All | Nav::Settings => true,
            Nav::State(s) => d.state == s,
            Nav::Category(c) => d.category == c,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupBy {
    Status,
    Category,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GroupKey {
    State(State),
    Category(Category),
}

pub enum Row {
    Header { key: GroupKey, count: usize },
    Item(usize),
}

/// A brief effect on a download's row: it just arrived, finished or failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowFx {
    Enter,
    Completed,
    Failed,
}

impl RowFx {
    fn duration(self) -> Duration {
        match self {
            RowFx::Enter => Duration::from_millis(380),
            RowFx::Completed | RowFx::Failed => Duration::from_millis(1400),
        }
    }
}

/// A row effect waiting to play or playing. It starts when the row is first
/// drawn, so a row that arrives with the next snapshot still plays it whole.
pub(super) struct PendingFx {
    kind: RowFx,
    queued: Instant,
    started: Option<Instant>,
}

/// How long the detail panel keeps drawing after it closes, while it slides out.
const DETAIL_EXIT: Duration = Duration::from_millis(450);

/// Slides the detail panel in and out: quick and critically damped.
const PANEL_SPRING: SpringConfig = SpringConfig::new(400., 40., 1.);

pub struct AppView {
    pub(super) store: Entity<AppStore>,
    pub(super) focus: FocusHandle,
    pub(super) nav: Nav,
    /// Where "Back to app" returns from settings.
    pub(super) prev_nav: Nav,
    pub(super) group_by: GroupBy,
    pub(super) collapsed: HashSet<GroupKey>,
    pub(super) search: Entity<InputState>,
    pub(super) query: String,
    pub(super) rows: Vec<Row>,
    /// Ids in visual order (for keyboard navigation and range selection).
    pub(super) order: Vec<String>,
    pub(super) cursor: Option<String>,
    pub(super) selected: BTreeSet<String>,
    pub(super) detail_open: bool,
    /// Whether the detail panel was showing on the last frame.
    detail_shown: bool,
    /// Until when a closing detail panel stays drawn while it slides out.
    detail_closing_until: Option<Instant>,
    /// Entrance and finish effects on rows, by download id.
    pub(super) row_fx: HashMap<String, PendingFx>,
    /// Rows have two heights (group headers, downloads), so the list measures them.
    pub(super) list_state: ListState,
    pub(super) settings_view: Option<Entity<SettingsView>>,
    pub(super) show_empty_categories: bool,
    pub(super) last_clipboard: Option<String>,
    _subscriptions: Vec<Subscription>,
    /// Re-renders while toasts are on screen, so the "Clear all" pill tracks
    /// toasts that time out on their own.
    notif_watch: Option<Task<()>>,
    _tasks: Vec<Task<()>>,
}

/// Vertical room kept above the toast stack for the "Clear all" pill.
pub const CLEAR_PILL_ROOM: f32 = 32.;

/// Height of the download list's toolbar (title, search, actions).
pub const TOOLBAR_HEIGHT: f32 = 64.;

impl AppView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let store = AppStore::global(cx);
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(t!("list.search_placeholder").to_string()));
        let mut subs = vec![];
        subs.push(cx.observe(&store, |this, _, cx| {
            this.rebuild_rows(cx);
            cx.notify();
        }));
        subs.push(cx.subscribe_in(&store, window, Self::on_store_event));
        subs.push(cx.subscribe_in(&search, window, |this, state, ev, window, cx| match ev {
            InputEvent::Change => {
                this.query = state.read(cx).value().to_string();
                this.rebuild_rows(cx);
                cx.notify();
            }
            InputEvent::PressEnter { .. } => this.focus.focus(window, cx),
            _ => {}
        }));
        subs.push(cx.observe_window_appearance(window, |_, _, cx| {
            let pref = AppStore::global(cx).read(cx).settings().theme;
            crate::theme::apply(pref, cx);
        }));
        subs.push(cx.observe_window_activation(window, |this, window, cx| {
            let visible = window.is_window_active();
            this.store.read(cx).send(Command::SetVisible(visible));
        }));

        // Periodic work: refresh details of the open item and watch the clipboard.
        let tick = cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(1500)).await;
                if this.update_in(cx, |this, window, cx| this.tick(window, cx)).is_err() {
                    break;
                }
            }
        });

        let mut this = Self {
            store,
            focus: cx.focus_handle(),
            nav: Nav::All,
            prev_nav: Nav::All,
            group_by: GroupBy::None,
            collapsed: HashSet::new(),
            search,
            query: String::new(),
            rows: vec![],
            order: vec![],
            cursor: None,
            selected: BTreeSet::new(),
            detail_open: false,
            detail_shown: false,
            detail_closing_until: None,
            row_fx: HashMap::new(),
            list_state: ListState::new(0, ListAlignment::Top, dp(600.)),
            settings_view: None,
            show_empty_categories: false,
            last_clipboard: None,
            _subscriptions: subs,
            notif_watch: None,
            _tasks: vec![tick],
        };
        // Don't offer whatever is already on the clipboard at launch.
        this.last_clipboard = cx.read_from_clipboard().and_then(|c| c.text());
        this.rebuild_rows(cx);
        this.focus.focus(window, cx);
        this
    }

    fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Effects for rows that were never drawn (filtered out, scrolled away).
        self.row_fx.retain(|_, fx| fx.queued.elapsed() < Duration::from_secs(5));
        self.watch_clipboard(window, cx);
        self.refresh_details(cx);
    }

    /// Asks the engine for the open item's pieces and connections while it runs.
    pub(super) fn refresh_details(&self, cx: &mut Context<Self>) {
        if !self.detail_open || self.nav == Nav::Settings {
            return;
        }
        let store = self.store.read(cx);
        if let Some(d) = self.cursor.as_ref().and_then(|id| store.download(id))
            && (d.state.is_live() || store.details(&d.id).is_none())
        {
            store.send(Command::RequestDetails(d.id.clone()));
        }
    }

    fn watch_clipboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.store.read(cx).settings().clipboard_monitor {
            return;
        }
        let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) else { return };
        if self.last_clipboard.as_deref() == Some(text.as_str()) {
            return;
        }
        self.last_clipboard = Some(text.clone());
        // The HTML is only read once the text changed: that's the cheap check.
        let html = crate::clipboard::read_html();
        let links = crate::clipboard::links_from(&text, html.as_deref(), false);
        if links.is_empty() {
            return;
        }
        let known: HashSet<&str> = self
            .store
            .read(cx)
            .snapshot()
            .downloads
            .iter()
            .filter_map(|d| d.uris.first().map(String::as_str))
            .collect();
        let links: Vec<String> = links.into_iter().filter(|l| !known.contains(l.as_str())).collect();
        if links.is_empty() {
            return;
        }
        let title = if links.len() == 1 {
            t!("window.clipboard.one", name = crate::clipboard::short_name(&links[0])).into_owned()
        } else {
            yadm_core::i18n::tn("window.clipboard.many", links.len() as u64)
        };
        let view = cx.entity().downgrade();
        let note = Notification::new()
            .title(t!("window.clipboard.title").to_string())
            .message(title)
            .action(move |_, _, _| {
                let view = view.clone();
                let links = links.clone();
                gpui_kit::component::button::Button::new("clip-add")
                    .label(t!("window.clipboard.add").to_string())
                    .on_click(move |_, window, cx| {
                        let req = AddRequest { uris: links.clone(), ..Default::default() };
                        view.update(cx, |this, cx| this.open_add(Some(req), window, cx)).ok();
                    })
            });
        window.push_notification(note, cx);
        cx.notify();
    }

    fn on_store_event(&mut self, _: &Entity<AppStore>, ev: &StoreEvent, window: &mut Window, cx: &mut Context<Self>) {
        let note = match ev {
            StoreEvent::Toast(kind, msg) => match kind {
                ToastKind::Info => Notification::info(msg.clone()),
                ToastKind::Success => Notification::success(msg.clone()),
                ToastKind::Error => Notification::error(msg.clone()),
            },
            // Toasts for these are posted by `crate::notify`, which also covers
            // a closed window; here the row only gets a brief effect.
            StoreEvent::Added { id, .. } => return self.queue_row_fx(id, RowFx::Enter),
            StoreEvent::Completed { id, .. } => return self.queue_row_fx(id, RowFx::Completed),
            StoreEvent::Failed { id, .. } => return self.queue_row_fx(id, RowFx::Failed),
            // Posted by `crate::notify`; the sidebar and Settings show the state.
            StoreEvent::Started { .. } | StoreEvent::Update(_) | StoreEvent::UpdateResult(_) => return,
            StoreEvent::BrowserRequest(req) => {
                cx.activate(true);
                window.activate_window();
                self.open_add(Some(req.clone()), window, cx);
                return;
            }
            StoreEvent::PairRequest { id, browser } => {
                cx.activate(true);
                window.activate_window();
                self.confirm_pair(*id, browser.clone(), window, cx);
                return;
            }
        };
        window.push_notification(note, cx);
        cx.notify();
    }

    fn queue_row_fx(&mut self, id: &str, kind: RowFx) {
        self.row_fx.insert(id.to_string(), PendingFx { kind, queued: Instant::now(), started: None });
    }

    /// The effect playing on a row and how far along it is (0..1), starting it
    /// on the row's first frame. Keeps frames coming until it ends.
    pub(super) fn row_fx_progress(&mut self, id: &str, window: &mut Window, cx: &App) -> Option<(RowFx, f32)> {
        let fx = self.row_fx.get_mut(id)?;
        let started = *fx.started.get_or_insert_with(Instant::now);
        let t = started.elapsed().as_secs_f32() / fx.kind.duration().as_secs_f32();
        if t >= 1. || cx.reduce_motion() {
            self.row_fx.remove(id);
            return None;
        }
        window.request_animation_frame();
        Some((fx.kind, t))
    }

    // ---- derived rows -----------------------------------------------------

    pub(super) fn visible_downloads<'a>(&self, all: &'a [Download]) -> Vec<(usize, &'a Download)> {
        let q = self.query.trim().to_lowercase();
        all.iter()
            .enumerate()
            .filter(|(_, d)| self.nav.matches(d))
            .filter(|(_, d)| {
                q.is_empty()
                    || d.name.to_lowercase().contains(&q)
                    || d.host().is_some_and(|h| h.to_lowercase().contains(&q))
                    || d.uris.first().is_some_and(|u| u.to_lowercase().contains(&q))
            })
            .collect()
    }

    pub(super) fn rebuild_rows(&mut self, cx: &mut Context<Self>) {
        let snap = self.store.read(cx).snapshot().clone();
        let mut items = self.visible_downloads(&snap.downloads);
        // Queued items follow aria2's queue order; others newest first.
        items.sort_by_key(|(i, d)| (d.queue_pos.unwrap_or(usize::MAX), *i));
        if !items.iter().any(|(_, d)| d.queue_pos.is_some()) {
            items.sort_by_key(|(i, _)| *i);
        }

        let mut rows = vec![];
        let mut order = vec![];
        let mut push_group = |key: GroupKey, members: Vec<(usize, &Download)>, rows: &mut Vec<Row>| {
            if members.is_empty() {
                return;
            }
            rows.push(Row::Header { key, count: members.len() });
            if !self.collapsed.contains(&key) {
                for (i, d) in members {
                    rows.push(Row::Item(i));
                    order.push(d.id.clone());
                }
            }
        };
        match self.group_by {
            GroupBy::Status => {
                for s in State::GROUPS {
                    let m = items.iter().filter(|(_, d)| d.state == s).cloned().collect();
                    push_group(GroupKey::State(s), m, &mut rows);
                }
            }
            GroupBy::Category => {
                for c in Category::ALL {
                    let m = items.iter().filter(|(_, d)| d.category == c).cloned().collect();
                    push_group(GroupKey::Category(c), m, &mut rows);
                }
            }
            GroupBy::None => {
                for (i, d) in &items {
                    rows.push(Row::Item(*i));
                    order.push(d.id.clone());
                }
            }
        }
        // The list keeps measured heights per row; it only needs to start over
        // when the pattern of headers and downloads changes, which also keeps
        // the scroll position across the once-a-second updates.
        let shape_changed = self.rows.len() != rows.len()
            || self.rows.iter().zip(&rows).any(|(a, b)| matches!(a, Row::Header { .. }) != matches!(b, Row::Header { .. }));
        if shape_changed {
            self.list_state.splice(0..self.list_state.item_count(), rows.len());
        }
        self.rows = rows;
        // Drop selections that disappeared.
        let alive: HashSet<&String> = snap.downloads.iter().map(|d| &d.id).collect();
        self.selected.retain(|id| alive.contains(id));
        if self.cursor.as_ref().is_some_and(|c| !alive.contains(c)) {
            self.cursor = None;
            self.detail_open = false;
        }
        self.order = order;
    }

    /// Rebuilds what was translated once and kept: the search placeholder and
    /// the settings view (its inputs' placeholders), reopened on the same page.
    fn language_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let placeholder = t!("list.search_placeholder").into_owned();
        self.search.update(cx, |s, cx| s.set_placeholder(placeholder, window, cx));
        if let Some(old) = self.settings_view.take() {
            let section = old.read(cx).section();
            self.set_nav(Nav::Settings, window, cx);
            if let Some(view) = &self.settings_view {
                view.update(cx, |v, cx| v.select(section, window, cx));
            }
        }
        cx.notify();
    }

    pub(super) fn set_nav(&mut self, nav: Nav, window: &mut Window, cx: &mut Context<Self>) {
        if nav == Nav::Settings && self.nav != Nav::Settings {
            self.prev_nav = self.nav;
        }
        self.nav = nav;
        if nav == Nav::Settings {
            let view = match &self.settings_view {
                Some(v) => v.clone(),
                None => {
                    let v = cx.new(|cx| SettingsView::new(window, cx));
                    self._subscriptions.push(cx.subscribe_in(&v, window, |this, _, ev, window, cx| match ev {
                        SettingsEvent::Close => this.set_nav(this.prev_nav, window, cx),
                        SettingsEvent::LanguageChanged => this.language_changed(window, cx),
                    }));
                    self.settings_view = Some(v.clone());
                    v
                }
            };
            view.focus_handle(cx).focus(window, cx);
        } else {
            self.focus.focus(window, cx);
        }
        self.selected.clear();
        self.rebuild_rows(cx);
        cx.notify();
    }

    /// Ids targeted by an action: the multi-selection, else the cursor row.
    pub(super) fn targets(&self) -> Vec<String> {
        if !self.selected.is_empty() {
            self.selected.iter().cloned().collect()
        } else {
            self.cursor.iter().cloned().collect()
        }
    }

    pub fn open_add(&mut self, req: Option<AddRequest>, window: &mut Window, cx: &mut Context<Self>) {
        AddDownload::open(req, window, cx);
    }

    /// Opens the add dialog, pre-filled with links from the clipboard if it
    /// holds any. Buttons call this directly rather than dispatching
    /// `NewDownload`, which travels from the focused element and so never
    /// reaches this view while focus is lost.
    pub(super) fn new_download(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = cx.read_from_clipboard().and_then(|c| c.text()).unwrap_or_default();
        let links = crate::clipboard::links_from(&text, crate::clipboard::read_html().as_deref(), true);
        let req = (!links.is_empty()).then(|| AddRequest { uris: links, ..Default::default() });
        self.open_add(req, window, cx)
    }

    // ---- actions ----------------------------------------------------------

    fn move_cursor(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.order.is_empty() {
            return;
        }
        let cur = self.cursor.as_ref().and_then(|c| self.order.iter().position(|o| o == c));
        let next = match cur {
            None => 0,
            Some(i) => (i as isize + delta).clamp(0, self.order.len() as isize - 1) as usize,
        };
        let id = self.order[next].clone();
        if let Some(row) = self.rows.iter().position(|r| matches!(r, Row::Item(i) if self.store.read(cx).snapshot().downloads.get(*i).is_some_and(|d| d.id == id))) {
            self.list_state.scroll_to_reveal_item(row);
        }
        self.cursor = Some(id);
        cx.notify();
    }

    /// Asks whether a browser extension may connect. Allowing hands it the
    /// pairing token; closing the dialog any other way refuses.
    fn confirm_pair(&mut self, id: u64, browser: String, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store.clone();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (allow, deny) = (store.clone(), store.clone());
            alert
                .entrance(gpui_kit::component::dialog::DialogEntrance::FadeSlide)
                .title(t!("window.pair.title", browser = browser).to_string())
                .description(t!("window.pair.description").to_string())
                .show_cancel(true)
                .cancel_text(t!("window.pair.deny").to_string())
                .ok_text(t!("window.pair.allow").to_string())
                .on_ok(move |_, _, cx| {
                    allow.read(cx).send(Command::AnswerPair { id, allow: true });
                    true
                })
                // Runs after Allow too; the engine ignores the second answer.
                .on_close(move |_, _, cx| deny.read(cx).send(Command::AnswerPair { id, allow: false }))
        });
    }

    /// Removes downloads. Unfinished ones always lose their partial files (there
    /// is nothing useful to keep); finished ones lose their files only when
    /// `delete_files` is set.
    pub(super) fn confirm_remove(&mut self, ids: Vec<String>, delete_files: bool, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store.clone();
        let snapshot = store.read(cx).snapshot().clone();
        let items: Vec<_> = ids.iter().filter_map(|id| snapshot.downloads.iter().find(|d| &d.id == id)).collect();
        if items.is_empty() {
            return;
        }
        let (finished, unfinished): (Vec<&Download>, Vec<&Download>) = items.iter().copied().partition(|d| d.state == State::Completed);
        let finished: Vec<String> = finished.iter().map(|d| d.id.clone()).collect();
        let unfinished: Vec<String> = unfinished.iter().map(|d| d.id.clone()).collect();
        if unfinished.is_empty() && !delete_files {
            // Dropping finished items from the list is harmless; don't ask.
            store.read(cx).send(Command::Remove { ids: finished, delete_files: false });
            return;
        }

        let trash = if cfg!(windows) {
            t!("window.trash.windows")
        } else if cfg!(target_os = "macos") {
            t!("window.trash.mac")
        } else {
            t!("window.trash.linux")
        };
        let n = items.len();
        let count = |key: &str| yadm_core::i18n::tn(key, n as u64);
        let title = match (n, unfinished.is_empty(), delete_files) {
            (1, false, _) => t!("window.remove.cancel_one", name = items[0].name).into_owned(),
            (1, true, _) => t!("window.remove.delete_one", name = items[0].name).into_owned(),
            (_, false, _) if finished.is_empty() => count("window.remove.cancel_many"),
            (_, true, _) => count("window.remove.delete_many"),
            _ => count("window.remove.remove_many"),
        };
        let description = if finished.is_empty() {
            t!("window.remove.desc_cancel", trash = trash)
        } else if unfinished.is_empty() {
            t!("window.remove.desc_delete", trash = trash)
        } else if delete_files {
            t!("window.remove.desc_delete_mixed", trash = trash)
        } else {
            t!("window.remove.desc_remove_mixed", trash = trash)
        }
        .into_owned();
        let ok_text: SharedString = if finished.is_empty() {
            if n == 1 { t!("window.remove.ok_cancel_one") } else { t!("window.remove.ok_cancel_many") }
        } else if delete_files {
            t!("window.remove.ok_delete")
        } else {
            t!("window.remove.ok_remove")
        }
        .to_string()
        .into();
        let keep_text: SharedString = t!("window.remove.keep").to_string().into();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (finished, unfinished) = (finished.clone(), unfinished.clone());
            let store = store.clone();
            alert
                .entrance(gpui_kit::component::dialog::DialogEntrance::FadeSlide)
                .title(title.clone())
                .description(description.clone())
                .show_cancel(true)
                .cancel_text(keep_text.clone())
                .ok_text(ok_text.clone())
                .ok_variant(gpui_kit::component::button::ButtonVariant::Danger)
                .on_ok(move |_, _, cx| {
                    let store = store.read(cx);
                    if !unfinished.is_empty() {
                        store.send(Command::Remove { ids: unfinished.clone(), delete_files: true });
                    }
                    if !finished.is_empty() {
                        store.send(Command::Remove { ids: finished.clone(), delete_files });
                    }
                    true
                })
        });
    }

    fn with_cursor_download(&self, cx: &App, f: impl FnOnce(&Download)) {
        if let Some(d) = self.cursor.as_ref().and_then(|id| self.store.read(cx).download(id)) {
            f(d);
        }
    }

    fn register_actions(&mut self, el: Div, cx: &mut Context<Self>) -> Div {
        el.on_action(cx.listener(|this, _: &SelectNext, _, cx| this.move_cursor(1, cx)))
            .on_action(cx.listener(|this, _: &SelectPrev, _, cx| this.move_cursor(-1, cx)))
            .on_action(cx.listener(|this, _: &ToggleSelect, _, cx| {
                if let Some(id) = this.cursor.clone()
                    && !this.selected.remove(&id)
                {
                    this.selected.insert(id);
                }
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| {
                this.selected = this.order.iter().cloned().collect();
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ToggleDetails, _, cx| {
                if this.cursor.is_none() {
                    this.cursor = this.order.first().cloned();
                }
                this.detail_open = this.cursor.is_some() && !this.detail_open;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &OpenDetails, _, cx| {
                if this.cursor.is_some() {
                    this.detail_open = true;
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &CloseOverlay, window, cx| {
                if !this.selected.is_empty() {
                    this.selected.clear();
                } else if this.detail_open {
                    this.detail_open = false;
                } else if !this.query.is_empty() {
                    this.search.update(cx, |s, cx| s.set_value("", window, cx));
                }
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &PauseResume, _, cx| {
                let store = this.store.read(cx);
                let ids = this.targets();
                let any_running = ids.iter().filter_map(|id| store.download(id)).any(|d| matches!(d.state, State::Active | State::Queued));
                store.send(if any_running { Command::Pause(ids) } else { Command::Resume(ids) });
            }))
            .on_action(cx.listener(|this, _: &RetrySelected, _, cx| {
                this.store.read(cx).send(Command::Retry(this.targets()));
            }))
            .on_action(cx.listener(|this, _: &RemoveSelected, window, cx| this.confirm_remove(this.targets(), false, window, cx)))
            .on_action(cx.listener(|this, _: &RemoveSelectedWithFiles, window, cx| this.confirm_remove(this.targets(), true, window, cx)))
            .on_action(cx.listener(|this, _: &RevealSelected, _, cx| {
                this.with_cursor_download(cx, |d| match d.local_path() {
                    Some(p) => crate::platform::reveal(cx, &p),
                    // No file yet (e.g. a video still downloading): open its folder.
                    None => crate::platform::open(cx, std::path::Path::new(&d.dir)),
                });
            }))
            .on_action(cx.listener(|this, _: &OpenSelected, _, cx| {
                this.with_cursor_download(cx, |d| {
                    if d.state == State::Completed
                        && let Some(p) = d.local_path()
                    {
                        crate::platform::open(cx, &p);
                    }
                });
            }))
            .on_action(cx.listener(|this, _: &CopySourceUrl, window, cx| {
                let mut url = None;
                this.with_cursor_download(cx, |d| url = d.uris.first().cloned());
                if let Some(u) = url {
                    cx.write_to_clipboard(ClipboardItem::new_string(u));
                    window.push_notification(Notification::info(t!("window.url_copied").to_string()), cx);
                }
            }))
            .on_action(cx.listener(|this, _: &MoveUp, _, cx| {
                if let Some(id) = this.cursor.clone() {
                    this.store.read(cx).send(Command::Move { id, pos: -1, absolute: false });
                }
            }))
            .on_action(cx.listener(|this, _: &MoveDown, _, cx| {
                if let Some(id) = this.cursor.clone() {
                    this.store.read(cx).send(Command::Move { id, pos: 1, absolute: false });
                }
            }))
            .on_action(cx.listener(|this, _: &PasteDownload, window, cx| {
                let text = cx.read_from_clipboard().and_then(|c| c.text()).unwrap_or_default();
                let links = crate::clipboard::links_from(&text, crate::clipboard::read_html().as_deref(), false);
                let req = (!links.is_empty()).then(|| AddRequest { uris: links, ..Default::default() });
                this.open_add(req, window, cx);
            }))
            .on_action(cx.listener(|this, _: &FocusSearch, window, cx| {
                if this.nav == Nav::Settings {
                    this.set_nav(Nav::All, window, cx);
                }
                this.search.update(cx, |s, cx| s.focus(window, cx));
            }))
    }

    fn register_global_actions(&mut self, el: Div, cx: &mut Context<Self>) -> Div {
        el.on_action(cx.listener(|this, _: &NewDownload, window, cx| this.new_download(window, cx)))
            .on_action(cx.listener(|this, _: &OpenCommandPalette, window, cx| crate::ui::palette::open(this, window, cx)))
            .on_action(cx.listener(|this, _: &OpenSettings, window, cx| this.set_nav(Nav::Settings, window, cx)))
            .on_action(cx.listener(|this, _: &CheckForUpdates, window, cx| {
                crate::update::send(yadm_core::selfupdate::UpdateCommand::Check { manual: true }, cx);
                this.set_nav(Nav::Settings, window, cx);
                if let Some(view) = this.settings_view.clone() {
                    view.update(cx, |v, cx| v.select(crate::ui::settings::Section::Advanced, window, cx));
                }
            }))
            .on_action(cx.listener(|_, _: &InstallUpdate, window, cx| crate::update::act(window, cx)))
            .on_action(cx.listener(|this, _: &OpenBandwidthSettings, window, cx| {
                this.set_nav(Nav::Settings, window, cx);
                if let Some(view) = this.settings_view.clone() {
                    view.update(cx, |v, cx| v.select(crate::ui::settings::Section::Bandwidth, window, cx));
                }
            }))
            .on_action(cx.listener(|this, a: &SetDownloadLimit, _, cx| {
                let bytes = a.bytes;
                this.store.update(cx, |store, cx| {
                    let mut s = store.settings().clone();
                    s.max_download_limit = bytes;
                    store.update_settings(s, cx);
                });
            }))
            .on_action(cx.listener(|this, _: &ShowAll, window, cx| this.set_nav(Nav::All, window, cx)))
            .on_action(cx.listener(|this, _: &ShowActive, window, cx| this.set_nav(Nav::State(State::Active), window, cx)))
            .on_action(cx.listener(|this, _: &ShowQueued, window, cx| this.set_nav(Nav::State(State::Queued), window, cx)))
            .on_action(cx.listener(|this, _: &ShowPaused, window, cx| this.set_nav(Nav::State(State::Paused), window, cx)))
            .on_action(cx.listener(|this, _: &ShowCompleted, window, cx| this.set_nav(Nav::State(State::Completed), window, cx)))
            .on_action(cx.listener(|this, _: &ShowFailed, window, cx| this.set_nav(Nav::State(State::Failed), window, cx)))
            .on_action(cx.listener(|this, _: &PauseAll, _, cx| this.store.read(cx).send(Command::PauseAll)))
            .on_action(cx.listener(|this, _: &ResumeAll, _, cx| this.store.read(cx).send(Command::ResumeAll)))
            .on_action(cx.listener(|this, _: &ClearFinished, _, cx| this.store.read(cx).send(Command::ClearFinished)))
            .on_action(cx.listener(|this, _: &OpenDownloadsFolder, _, cx| {
                let dir = this.store.read(cx).settings().download_dir.clone();
                crate::platform::open(cx, std::path::Path::new(&dir));
            }))
            .on_action(cx.listener(|this, _: &CycleTheme, _, cx| {
                this.store.update(cx, |store, cx| {
                    let mut s = store.settings().clone();
                    s.theme = match s.theme {
                        yadm_core::ThemePref::System => yadm_core::ThemePref::Dark,
                        yadm_core::ThemePref::Dark => yadm_core::ThemePref::Light,
                        yadm_core::ThemePref::Light => yadm_core::ThemePref::System,
                    };
                    crate::theme::apply(s.theme, cx);
                    store.update_settings(s, cx);
                });
            }))
    }
}

impl Focusable for AppView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for AppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Windows and client-decorated Linux get a caption row with window controls.
        let title_bar = crate::ui::kit::title_bar(window, cx);
        let root = h_flex()
            .w_full()
            .flex_1()
            .min_h_0()
            .bg(cx.theme().sidebar)
            .text_color(cx.theme().foreground)
            .text_size(dp(14.));
        // Settings take over the whole window, with their own sidebar.
        let root = if let (Nav::Settings, Some(view)) = (&self.nav, &self.settings_view) {
            root.child(view.clone())
        } else {
            let list = self.render_list(window, cx);
            let main = self.register_actions(list, cx).into_any_element();
            // The detail panel steps aside while the window is too narrow to
            // leave the list readable; it returns when the window widens.
            let list_room = window.viewport_size().width
                - dp(crate::ui::sidebar::SIDEBAR_W + 12. + crate::ui::detail::DETAIL_W);
            let show_detail = self.detail_open && list_room >= dp(480.);
            // A closing panel keeps drawing while it slides out, then goes away.
            if self.detail_shown && !show_detail {
                self.detail_closing_until = Some(Instant::now() + DETAIL_EXIT);
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(DETAIL_EXIT).await;
                    this.update(cx, |_, cx| cx.notify()).ok();
                })
                .detach();
            }
            if show_detail {
                self.detail_closing_until = None;
            }
            self.detail_shown = show_detail;
            let draw_detail = show_detail || self.detail_closing_until.is_some_and(|t| Instant::now() < t);
            // Clips the panel to its sliding width. The panel sits against the
            // list, so the edge facing the list shows first.
            let detail = div()
                .h_full()
                .flex_shrink_0()
                .flex()
                .when(crate::ui::kit::rtl(), |this| this.justify_end())
                .overflow_hidden()
                .when(draw_detail, |this| this.child(self.render_detail(window, cx)))
                .with_spring(
                    "detail-panel",
                    SpringAnimation::new(PANEL_SPRING).to(if show_detail { 1. } else { 0. }).from(0.),
                    |el, t| {
                        let t = t.clamp(0., 1.);
                        el.w(dp(crate::ui::detail::DETAIL_W * t)).opacity(t)
                    },
                );
            root.child(self.render_sidebar(window, cx)).child(
                // The inset content panel.
                div().flex_1().min_w_0().h_full().py(dp(12.)).pe(dp(12.)).child(
                    v_flex()
                        .size_full()
                        .rounded(dp(16.))
                        .border_1()
                        .border_color(cx.theme().border)
                        .bg(cx.theme().background)
                        .overflow_hidden()
                        .child(
                            h_flex()
                                .flex_1()
                                .min_h_0()
                                .w_full()
                                .child(div().flex_1().min_w_0().h_full().child(main))
                                .child(detail),
                        ),
                ),
            )
        };
        let root = root.on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                let torrents: Vec<_> = paths.paths().iter().filter(|p| p.extension().is_some_and(|e| e == "torrent" || e == "metalink" || e == "meta4")).cloned().collect();
                for p in torrents {
                    match std::fs::read(&p) {
                        Ok(bytes) => {
                            let metalink = p.extension().is_some_and(|e| e != "torrent");
                            this.store.read(cx).send(Command::Add(AddRequest { torrent: Some(bytes), metalink, ..Default::default() }));
                        }
                        Err(e) => window.push_notification(Notification::error(t!("window.read_failed", path = p.display(), error = e).to_string()), cx),
                    }
                }
            }));
        let root = self.register_global_actions(root, cx);
        let clear_pill = self.render_clear_notifications(window, cx);
        v_flex().relative().size_full().text_start().bg(cx.theme().sidebar).children(title_bar).child(root).children(clear_pill)
    }
}

impl AppView {
    /// "Clear all (n)" pill above the toast stack, shown while 2+ toasts are up.
    /// gpui-kit draws the toasts in its own overlay, so the pill is placed from
    /// the theme's notification margins (see `theme::apply`).
    fn render_clear_notifications(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        use gpui_kit::component::Sizable as _;
        use gpui_kit::component::button::{Button, ButtonRounded};

        let count = window.notifications(cx).len();
        if count > 0 && self.notif_watch.is_none() {
            self.notif_watch = Some(cx.spawn_in(window, async move |this, cx| {
                loop {
                    cx.background_executor().timer(Duration::from_millis(250)).await;
                    let live = this
                        .update_in(cx, |_, window, cx| {
                            cx.notify();
                            window.notifications(cx).len()
                        })
                        .unwrap_or(0);
                    if live == 0 {
                        break;
                    }
                }
                this.update(cx, |this, _| this.notif_watch = None).ok();
            }));
        }
        if count < 2 {
            return None;
        }

        let margins = cx.theme().notification.margins.clone();
        let room = dp(CLEAR_PILL_ROOM);
        Some(
            div()
                .absolute()
                // In the room kept under the toast stack.
                .bottom(margins.bottom - room)
                .when(crate::ui::kit::rtl(), |this| this.left(margins.left))
                .when(!crate::ui::kit::rtl(), |this| this.right(margins.right))
                .h(room)
                .flex()
                .items_center()
                // Swallow clicks so the toolbar underneath doesn't get them too.
                .occlude()
                .child(
                    Button::new("clear-notifications")
                        .small()
                        .outline()
                        .rounded(ButtonRounded::Large)
                        .label(t!("window.clear_all", n = count).to_string())
                        .tooltip(t!("window.clear_all_tooltip").to_string())
                        .on_click(cx.listener(|_, _, window, cx| {
                            window.clear_notifications(cx);
                            cx.notify();
                        })),
                )
                .into_any_element(),
        )
    }
}
