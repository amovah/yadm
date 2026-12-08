//! The UI-side mirror of engine state. One entity per app; views observe it.

use gpui_kit::{App, AppContext as _, AsyncApp, Context, Entity, EventEmitter, Global};
use std::collections::VecDeque;
use std::sync::Arc;
use yadm_core::selfupdate::{ApplyResult, UpdateStatus};
use yadm_core::{AddRequest, Command, Details, Download, EngineHandle, Event, Settings, Snapshot, ToastKind};

pub enum StoreEvent {
    Toast(ToastKind, String),
    Completed { id: String, name: String },
    Failed { id: String, name: String, error: String },
    BrowserRequest(AddRequest),
    Added { id: String, name: String },
    Started { id: String, name: String },
    /// A browser extension asks to pair (see [`yadm_core::Command::AnswerPair`]).
    PairRequest { id: u64, browser: String },
    /// YADM's own update changed state.
    Update(UpdateStatus),
    /// How installing the last update went (after the restart).
    UpdateResult(ApplyResult),
}

pub struct AppStore {
    engine: EngineHandle,
    snapshot: Arc<Snapshot>,
    settings: Settings,
    /// Total download speed of the latest snapshots, oldest first.
    speed_history: VecDeque<u64>,
    /// The latest details asked for (peers, pieces…), for the detail panel.
    details: Option<Box<Details>>,
    /// Where YADM's own update stands.
    update: UpdateStatus,
}

/// How many speed samples the sidebar graph shows.
const SPEED_HISTORY: usize = 60;

impl EventEmitter<StoreEvent> for AppStore {}

/// Global handle so any view can reach the store.
pub struct GlobalStore(pub Entity<AppStore>);
impl Global for GlobalStore {}

impl AppStore {
    pub fn new(engine: EngineHandle, settings: Settings) -> Self {
        Self { engine, snapshot: Arc::new(Snapshot::default()), settings, speed_history: VecDeque::with_capacity(SPEED_HISTORY), details: None, update: UpdateStatus::Idle }
    }

    pub fn global(cx: &App) -> Entity<AppStore> {
        cx.global::<GlobalStore>().0.clone()
    }

    pub fn snapshot(&self) -> &Arc<Snapshot> {
        &self.snapshot
    }

    /// Recent total download speeds, oldest first, for the sidebar graph.
    pub fn speed_history(&self) -> Vec<u64> {
        self.speed_history.iter().copied().collect()
    }

    /// Details of download `id`, if they were fetched (see [`Command::RequestDetails`]).
    pub fn details(&self, id: &str) -> Option<&Details> {
        self.details.as_deref().filter(|d| d.id == id)
    }

    pub fn update(&self) -> &UpdateStatus {
        &self.update
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    pub fn download(&self, id: &str) -> Option<&Download> {
        self.snapshot.downloads.iter().find(|d| d.id == id)
    }

    pub fn send(&self, cmd: Command) {
        self.engine.send(cmd);
    }

    pub fn engine(&self) -> &EngineHandle {
        &self.engine
    }

    pub fn update_settings(&mut self, settings: Settings, cx: &mut Context<Self>) {
        if settings == self.settings {
            return;
        }
        self.settings = settings.clone();
        self.engine.send(Command::UpdateSettings(Box::new(settings)));
        cx.notify();
    }

    fn apply(&mut self, event: Event, cx: &mut Context<Self>) {
        match event {
            Event::Snapshot(s) => {
                if self.speed_history.len() == SPEED_HISTORY {
                    self.speed_history.pop_front();
                }
                self.speed_history.push_back(s.global.dl_speed);
                self.snapshot = s;
                cx.notify();
            }
            Event::Details(d) => {
                self.details = Some(d);
                cx.notify();
            }
            Event::Completed { id, name } => cx.emit(StoreEvent::Completed { id, name }),
            Event::Failed { id, name, error } => cx.emit(StoreEvent::Failed { id, name, error }),
            Event::Toast { kind, message } => cx.emit(StoreEvent::Toast(kind, message)),
            Event::BrowserRequest(req) => cx.emit(StoreEvent::BrowserRequest(req)),
            Event::Added { id, name } => cx.emit(StoreEvent::Added { id, name }),
            Event::Started { id, name } => cx.emit(StoreEvent::Started { id, name }),
            Event::PairRequest { id, browser } => cx.emit(StoreEvent::PairRequest { id, browser }),
            Event::SettingsChanged(s) => {
                self.settings = *s;
                cx.notify();
            }
            Event::AppUpdate(status) => {
                self.update = status.clone();
                cx.notify();
                cx.emit(StoreEvent::Update(status));
            }
            Event::AppUpdateApply(launch) => cx.defer(move |cx| crate::update::restart_into(launch, cx)),
            Event::AppUpdateResult(r) => cx.emit(StoreEvent::UpdateResult(r)),
        }
    }

    /// Pumps engine events into the store on the foreground executor.
    pub fn start_pump(store: &Entity<AppStore>, cx: &mut App) {
        let events = store.read(cx).engine.events.clone();
        let store = store.downgrade();
        cx.spawn(async move |cx: &mut AsyncApp| {
            while let Ok(ev) = events.recv().await {
                // Coalesce bursts of snapshots: only the latest matters.
                let mut batch = vec![ev];
                while let Ok(more) = events.try_recv() {
                    batch.push(more);
                }
                let mut last_snapshot = None;
                let mut others = vec![];
                for e in batch {
                    match e {
                        Event::Snapshot(s) => last_snapshot = Some(s),
                        e => others.push(e),
                    }
                }
                let ok = store.update(cx, |store, cx| {
                    for e in others {
                        store.apply(e, cx);
                    }
                    if let Some(s) = last_snapshot {
                        store.apply(Event::Snapshot(s), cx);
                    }
                });
                if ok.is_err() {
                    break;
                }
            }
        })
        .detach();
    }
}

pub fn new_store(engine: EngineHandle, settings: Settings, cx: &mut App) -> Entity<AppStore> {
    let store = cx.new(|_| AppStore::new(engine, settings));
    cx.set_global(GlobalStore(store.clone()));
    AppStore::start_pump(&store, cx);
    store
}
