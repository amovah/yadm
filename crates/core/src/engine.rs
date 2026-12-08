//! The engine actor: supervises aria2c, mirrors its state into [`Download`]s,
//! applies schedules and serves the browser bridge.

use crate::category::Category;
use crate::model::*;
use crate::paths::Paths;
use crate::schedule::{self, Effective};
use crate::selfupdate;
use crate::settings::{BridgeSettings, Settings};
use crate::store::Store;
use crate::video::job::{self, JobEvent, JobHandle, JobSpec};
use crate::video::{self, Tools};
use rust_i18n::t;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use yadm_aria2::{
    Client, DownloadStatus, LIST_KEYS, NotificationKind, Options, Sidecar, SidecarConfig, Status,
};
use yadm_bridge::{Bridge, BridgeConfig, BridgeMessage, BrowserAction, BrowserRequest, HandoffStatus};

/// Handle held by the UI. Cloneable; dropping all handles does not stop the
/// engine — send [`Command::Shutdown`].
#[derive(Clone)]
pub struct EngineHandle {
    commands: async_channel::Sender<Command>,
    pub events: async_channel::Receiver<Event>,
}

impl EngineHandle {
    pub fn send(&self, cmd: Command) {
        let _ = self.commands.try_send(cmd);
    }

    /// Sends `Shutdown` and waits (bounded) for the engine to stop aria2 cleanly.
    pub fn shutdown_blocking(&self, timeout: Duration) {
        let (tx, rx) = std::sync::mpsc::channel();
        let commands = self.commands.clone();
        std::thread::spawn(move || {
            let _ = commands.send_blocking(Command::Shutdown);
            // The engine closes the event channel when done.
            let _ = tx.send(());
        });
        let _ = rx.recv_timeout(timeout);
        let deadline = Instant::now() + timeout;
        while !self.events.is_closed() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

pub struct Engine;

impl Engine {
    /// Starts the engine on its own thread with a tokio runtime.
    pub fn start(paths: Paths, settings: Settings) -> EngineHandle {
        let (cmd_tx, ui_rx) = async_channel::unbounded();
        let (ev_tx, ev_rx) = async_channel::unbounded();
        std::thread::Builder::new()
            .name("yadm-engine".into())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                    .expect("tokio runtime");
                rt.block_on(async move {
                    // The updater runs beside the actor and doesn't need aria2:
                    // its commands are routed to it, everything else to the actor.
                    let (upd_tx, upd_rx) = async_channel::unbounded();
                    let (settings_tx, settings_rx) = tokio::sync::watch::channel(settings.clone());
                    tokio::spawn(selfupdate::run(paths.clone(), settings_rx, upd_rx, ev_tx.clone()));
                    let (actor_tx, cmd_rx) = async_channel::unbounded();
                    tokio::spawn(async move {
                        while let Ok(cmd) = ui_rx.recv().await {
                            match cmd {
                                Command::AppUpdate(c) => {
                                    let _ = upd_tx.send(c).await;
                                }
                                cmd => {
                                    if let Command::UpdateSettings(s) = &cmd {
                                        settings_tx.send_replace((**s).clone());
                                    }
                                    if actor_tx.send(cmd).await.is_err() {
                                        break;
                                    }
                                }
                            }
                        }
                    });
                    match Actor::new(paths, settings, ev_tx.clone()) {
                        Ok(actor) => actor.run(cmd_rx).await,
                        Err(e) => {
                            let snap = Snapshot {
                                engine: EngineStatus::Failed(format!("{e:#}")),
                                ..Default::default()
                            };
                            let _ = ev_tx.send(Event::Snapshot(Arc::new(snap))).await;
                            while let Ok(cmd) = cmd_rx.recv().await {
                                if matches!(cmd, Command::Shutdown) {
                                    break;
                                }
                            }
                        }
                    }
                    ev_tx.close();
                });
            })
            .expect("spawn engine thread");
        EngineHandle {
            commands: cmd_tx,
            events: ev_rx,
        }
    }
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn s(v: impl ToString) -> Value {
    Value::String(v.to_string())
}

/// File name guessed from a URL's last path segment.
/// How long a `Started` event waits for aria2 to learn the file's real name.
const START_NAME_WAIT: Duration = Duration::from_secs(5);

pub fn name_from_uri(uri: &str) -> String {
    if uri.starts_with("magnet:") {
        if let Ok(u) = url::Url::parse(uri) {
            if let Some((_, dn)) = u.query_pairs().find(|(k, _)| k == "dn") {
                return dn.into_owned();
            }
            if let Some((_, xt)) = u.query_pairs().find(|(k, _)| k == "xt") {
                let hash = xt.rsplit(':').next().unwrap_or_default().to_string();
                return format!("Magnet {}", &hash[..hash.len().min(12)]);
            }
        }
        return "Magnet link".into();
    }
    let Ok(u) = url::Url::parse(uri) else {
        return uri.to_string();
    };
    u.path_segments()
        .and_then(|mut s| s.next_back())
        .filter(|s| !s.is_empty())
        .map(|s| {
            percent_encoding::percent_decode_str(s)
                .decode_utf8_lossy()
                .into_owned()
        })
        .or_else(|| u.host_str().map(str::to_owned))
        .unwrap_or_else(|| uri.to_string())
}

struct Actor {
    paths: Paths,
    settings: Settings,
    store: Store,
    ev: async_channel::Sender<Event>,

    downloads: Vec<Download>,
    by_gid: HashMap<String, DownloadId>,
    global: GlobalStats,
    engine: EngineStatus,

    client: Option<Client>,
    applied: Effective,
    schedule_label: Option<String>,
    /// gids paused by the scheduler (resumed when its window ends).
    schedule_paused: HashSet<String>,

    dirty: HashSet<DownloadId>,
    /// Downloads that went active before aria2 knew their file name: their
    /// `Started` event waits for the real name (or [`START_NAME_WAIT`]).
    pending_start: HashMap<DownloadId, Instant>,
    last_flush: Instant,
    visible: bool,

    bridge: Option<(Bridge, BridgeSettings)>,
    bridge_tx: async_channel::Sender<BridgeMessage>,
    bridge_rx: async_channel::Receiver<BridgeMessage>,
    /// Extension pairing requests waiting for the user's answer.
    pending_pairs: HashMap<u64, tokio::sync::oneshot::Sender<bool>>,
    next_pair: u64,

    /// yt-dlp/ffmpeg/deno locations.
    tools: Tools,
    /// Running yt-dlp processes and their generation (stale events are ignored).
    video_jobs: HashMap<DownloadId, (u64, JobHandle)>,
    video_tx: async_channel::Sender<(VideoTag, JobEvent)>,
    video_rx: async_channel::Receiver<(VideoTag, JobEvent)>,
    next_job: u64,
    /// Video downloads paused by the scheduler.
    schedule_paused_video: HashSet<DownloadId>,
    /// Results of a background `yt-dlp -U`.
    update_tx: async_channel::Sender<Result<String, String>>,
    update_rx: async_channel::Receiver<Result<String, String>>,
}

type VideoTag = (DownloadId, u64);

enum Flow {
    Restart,
    Shutdown,
}

impl Actor {
    fn new(
        paths: Paths,
        settings: Settings,
        ev: async_channel::Sender<Event>,
    ) -> anyhow::Result<Self> {
        let store = Store::open(&paths.database())?;
        let mut downloads = store.all()?;
        for d in &mut downloads {
            // Nothing is transferring until aria2 reports in.
            d.dl_speed = 0;
            d.ul_speed = 0;
            // yt-dlp processes died with the app; requeue them to resume.
            if d.kind == DownloadKind::Video && d.state == State::Active {
                d.state = State::Queued;
            }
        }
        let by_gid = downloads
            .iter()
            .filter_map(|d| Some((d.gid.clone()?, d.id.clone())))
            .collect();
        let (bridge_tx, bridge_rx) = async_channel::unbounded();
        let (video_tx, video_rx) = async_channel::unbounded();
        let (update_tx, update_rx) = async_channel::unbounded();
        Ok(Self {
            paths,
            settings,
            store,
            ev,
            downloads,
            by_gid,
            global: GlobalStats::default(),
            engine: EngineStatus::Starting,
            client: None,
            applied: Effective::default(),
            schedule_label: None,
            schedule_paused: HashSet::new(),
            dirty: HashSet::new(),
            pending_start: HashMap::new(),
            last_flush: Instant::now(),
            visible: true,
            bridge: None,
            bridge_tx,
            bridge_rx,
            pending_pairs: HashMap::new(),
            next_pair: 0,
            tools: Tools::default(),
            video_jobs: HashMap::new(),
            video_tx,
            video_rx,
            next_job: 0,
            schedule_paused_video: HashSet::new(),
            update_tx,
            update_rx,
        })
    }

    // ---- lifecycle --------------------------------------------------------

    async fn run(mut self, cmds: async_channel::Receiver<Command>) {
        self.ensure_bridge().await;
        self.publish().await;
        self.refresh_tools().await;
        self.pump_video();
        self.publish().await;
        let mut backoff = Duration::from_secs(1);
        loop {
            self.engine = EngineStatus::Starting;
            self.publish().await;
            let cfg = SidecarConfig {
                binary: None,
                state_dir: self.paths.engine_dir(),
                download_dir: self.settings.download_dir.clone(),
                options: self
                    .settings
                    .aria2_global_options()
                    .into_iter()
                    .filter(|(k, _)| k != "dir")
                    .collect(),
            };
            match Sidecar::start(&cfg).await {
                Ok((sidecar, client)) => {
                    backoff = Duration::from_secs(1);
                    let version = client
                        .get_version()
                        .await
                        .map(|v| v.version)
                        .unwrap_or_default();
                    tracing::info!(%version, "aria2 ready");
                    self.engine = EngineStatus::Running { version };
                    self.client = Some(client);
                    self.applied = Effective::default();
                    self.schedule_paused.clear();
                    let flow = self.connected(sidecar, &cmds).await;
                    self.client = None;
                    match flow {
                        Flow::Shutdown => break,
                        Flow::Restart => {}
                    }
                }
                Err(e) => {
                    tracing::error!("aria2 failed to start: {e:#}");
                    self.engine = EngineStatus::Failed(format!("{e:#}"));
                    self.publish().await;
                    // Keep serving commands (settings, shutdown) while waiting to retry.
                    let deadline = tokio::time::sleep(backoff);
                    tokio::pin!(deadline);
                    backoff = (backoff * 2).min(Duration::from_secs(30));
                    loop {
                        tokio::select! {
                            _ = &mut deadline => break,
                            cmd = cmds.recv() => match cmd {
                                Ok(Command::Shutdown) | Err(_) => {
                                    self.stop_all_video();
                                    self.flush(true);
                                    return;
                                }
                                Ok(cmd) => {
                                    self.handle(cmd).await;
                                    self.publish().await;
                                }
                            },
                            msg = self.video_rx.recv() => if let Ok(msg) = msg {
                                self.on_video(msg).await;
                                self.publish().await;
                            },
                            res = self.update_rx.recv() => if let Ok(res) = res {
                                self.updated(res).await;
                            },
                        }
                    }
                }
            }
        }
        self.stop_all_video();
        self.flush(true);
    }

    async fn connected(
        &mut self,
        mut sidecar: Sidecar,
        cmds: &async_channel::Receiver<Command>,
    ) -> Flow {
        let client = self.client.clone().expect("client");
        let mut notes = client.subscribe();
        self.apply_schedule(true).await;
        self.sync().await;

        let mut tick = tokio::time::interval(Duration::from_millis(500));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut sched = tokio::time::interval(Duration::from_secs(15));
        let mut hidden_skip = 0u8;

        loop {
            tokio::select! {
                cmd = cmds.recv() => {
                    let Ok(cmd) = cmd else { return self.shutdown(&mut sidecar).await };
                    if matches!(cmd, Command::Shutdown) {
                        return self.shutdown(&mut sidecar).await;
                    }
                    self.handle(cmd).await;
                    self.sync().await;
                }
                note = notes.recv() => {
                    if let Ok(n) = note
                        && matches!(n.kind, NotificationKind::Complete | NotificationKind::Error | NotificationKind::Stop | NotificationKind::BtComplete)
                    {
                        self.sync().await;
                    }
                }
                _ = tick.tick() => {
                    // Poll at 500ms while visible, ~2s while hidden (tray only).
                    hidden_skip = hidden_skip.wrapping_add(1);
                    if self.visible || hidden_skip % 4 == 0 {
                        self.sync().await;
                    }
                    if client.is_closed() {
                        tracing::warn!("aria2 connection closed; restarting");
                        return Flow::Restart;
                    }
                }
                _ = sched.tick() => self.apply_schedule(false).await,
                msg = self.video_rx.recv() => if let Ok(msg) = msg {
                    self.on_video(msg).await;
                },
                res = self.update_rx.recv() => if let Ok(res) = res {
                    self.updated(res).await;
                },
                msg = self.bridge_rx.recv() => match msg {
                    Ok(BridgeMessage::Download { req, reply }) => {
                        let id = self.browser_request(req).await;
                        let _ = reply.send(id);
                    }
                    Ok(BridgeMessage::Status { ids, reply }) => {
                        let _ = reply.send(self.browser_status(ids));
                    }
                    Ok(BridgeMessage::Pair { browser, reply }) => {
                        self.next_pair += 1;
                        let id = self.next_pair;
                        // Drop requests whose extension already gave up waiting.
                        self.pending_pairs.retain(|_, r| !r.is_closed());
                        self.pending_pairs.insert(id, reply);
                        self.emit(Event::PairRequest { id, browser }).await;
                    }
                    Err(_) => {}
                },
                status = sidecar.wait() => {
                    tracing::error!("aria2 exited: {status:?}");
                    self.engine = EngineStatus::Failed(t!("core.engine.restarting").into_owned());
                    self.publish().await;
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    return Flow::Restart;
                }
            }
        }
    }

    async fn shutdown(&mut self, sidecar: &mut Sidecar) -> Flow {
        if let Some(c) = &self.client {
            let _ = c.save_session().await;
            let _ = tokio::time::timeout(Duration::from_secs(2), c.shutdown()).await;
        }
        let _ = tokio::time::timeout(Duration::from_secs(3), sidecar.wait()).await;
        sidecar.kill().await;
        self.stop_all_video();
        self.flush(true);
        Flow::Shutdown
    }

    async fn emit(&self, e: Event) {
        let _ = self.ev.send(e).await;
    }

    /// [`Self::emit`] for code that can't await; the channel is unbounded.
    fn emit_now(&self, e: Event) {
        let _ = self.ev.try_send(e);
    }

    async fn toast(&self, kind: ToastKind, message: impl Into<String>) {
        self.emit(Event::Toast {
            kind,
            message: message.into(),
        })
        .await;
    }

    async fn publish(&self) {
        let snap = Snapshot {
            downloads: self.downloads.clone(),
            global: self.global.clone(),
            engine: self.engine.clone(),
            schedule: self.schedule_label.clone(),
            tools: self.tools.clone(),
        };
        self.emit(Event::Snapshot(Arc::new(snap))).await;
    }

    fn flush(&mut self, force: bool) {
        if self.dirty.is_empty() || (!force && self.last_flush.elapsed() < Duration::from_secs(5)) {
            return;
        }
        let dirty = std::mem::take(&mut self.dirty);
        let items: Vec<&Download> = self
            .downloads
            .iter()
            .filter(|d| dirty.contains(&d.id))
            .collect();
        if let Err(e) = self.store.upsert_many(items) {
            tracing::error!("store flush failed: {e:#}");
        }
        self.last_flush = Instant::now();
    }

    fn idx(&self, id: &str) -> Option<usize> {
        self.downloads.iter().position(|d| d.id == id)
    }

    fn get(&self, id: &str) -> Option<&Download> {
        self.downloads.iter().find(|d| d.id == id)
    }

    fn bind_gid(&mut self, idx: usize, gid: String) {
        if let Some(old) = self.downloads[idx].gid.take() {
            self.by_gid.remove(&old);
        }
        self.by_gid
            .insert(gid.clone(), self.downloads[idx].id.clone());
        self.downloads[idx].gid = Some(gid);
    }

    // ---- sync -------------------------------------------------------------

    async fn sync(&mut self) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let keys = json!(LIST_KEYS);
        let res = client
            .multicall(vec![
                ("aria2.tellActive", vec![keys.clone()]),
                (
                    "aria2.tellWaiting",
                    vec![json!(0), json!(10_000), keys.clone()],
                ),
                ("aria2.tellStopped", vec![json!(0), json!(10_000), keys]),
                ("aria2.getGlobalStat", vec![]),
            ])
            .await;
        let Ok(mut res) = res else { return };
        if res.len() != 4 {
            return;
        }
        let parse = |v: Result<Value, yadm_aria2::Error>| -> Vec<Status> {
            v.ok()
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default()
        };
        if let Some(Ok(g)) = res.pop()
            && let Ok(g) = serde_json::from_value::<yadm_aria2::GlobalStat>(g)
        {
            self.global = GlobalStats {
                dl_speed: g.download_speed,
                ul_speed: g.upload_speed,
                active: g.num_active,
                waiting: g.num_waiting,
            };
            for d in &self.downloads {
                if d.kind == DownloadKind::Video && d.state == State::Active {
                    self.global.dl_speed += d.dl_speed;
                    self.global.active += 1;
                }
            }
        }
        let stopped = parse(res.pop().unwrap());
        let waiting = parse(res.pop().unwrap());
        let active = parse(res.pop().unwrap());

        let mut seen = HashSet::new();
        for st in &active {
            self.merge(st, None, &mut seen).await;
        }
        for (i, st) in waiting.iter().enumerate() {
            self.merge(st, Some(i), &mut seen).await;
        }
        for st in &stopped {
            self.merge(st, None, &mut seen).await;
        }

        // Live records aria2 no longer knows about were lost (e.g. session not saved).
        for d in &mut self.downloads {
            if d.kind != DownloadKind::Video && d.state.is_live() && !seen.contains(&d.id) {
                d.state = State::Failed;
                d.dl_speed = 0;
                d.ul_speed = 0;
                d.error = Some(t!("core.engine.lost_download").into_owned());
                self.dirty.insert(d.id.clone());
            }
            if !matches!(d.state, State::Queued) {
                d.queue_pos = None;
            }
        }
        // Removed via another client: drop it.
        let removed: Vec<_> = self
            .downloads
            .iter()
            .filter(|d| d.state == State::Removed)
            .map(|d| d.id.clone())
            .collect();
        for id in removed {
            self.forget(&id);
        }
        self.flush(false);
        self.publish().await;
    }

    async fn merge(
        &mut self,
        st: &Status,
        queue_pos: Option<usize>,
        seen: &mut HashSet<DownloadId>,
    ) {
        // A metadata/.torrent download that spawned a follow-up: hand the record over.
        if let Some(next) = st.followed_by.first() {
            if let Some(id) = self.by_gid.get(&st.gid).cloned()
                && let Some(i) = self.idx(&id)
            {
                self.bind_gid(i, next.clone());
                seen.insert(id);
            }
            return;
        }

        let idx = match self.by_gid.get(&st.gid).and_then(|id| self.idx(id)) {
            Some(i) => i,
            None => {
                let rebind = st
                    .following
                    .as_ref()
                    .and_then(|f| self.by_gid.get(f))
                    .and_then(|id| self.idx(id))
                    .or_else(|| {
                        // A restored session entry whose gid changed: match by hash or URI.
                        let uri = st
                            .files
                            .first()
                            .and_then(|f| f.uris.first())
                            .map(|u| u.uri.as_str());
                        self.downloads.iter().position(|d| {
                            d.kind != DownloadKind::Video
                                && d.state.is_live()
                                && !seen.contains(&d.id)
                                && d.gid
                                    .as_ref()
                                    .is_none_or(|g| !self.by_gid.contains_key(g) || g == &st.gid)
                                && ((st.info_hash.is_some() && d.info_hash == st.info_hash)
                                    || (uri.is_some() && d.uris.first().map(String::as_str) == uri))
                        })
                    });
                match rebind {
                    Some(i) => {
                        self.bind_gid(i, st.gid.clone());
                        i
                    }
                    None => {
                        if st.status == DownloadStatus::Removed {
                            return;
                        }
                        // Unknown download (added before the DB existed or by another client).
                        let uris: Vec<String> = st
                            .files
                            .first()
                            .map(|f| f.uris.iter().map(|u| u.uri.clone()).collect())
                            .unwrap_or_default();
                        let name = st.name().unwrap_or_else(|| {
                            uris.first().map(|u| name_from_uri(u)).unwrap_or_default()
                        });
                        let d = Download {
                            id: uuid::Uuid::new_v4().to_string(),
                            kind: if st.bittorrent.is_some() {
                                DownloadKind::Torrent
                            } else {
                                DownloadKind::Http
                            },
                            category: if st.bittorrent.is_some() {
                                Category::Torrents
                            } else {
                                Category::from_name(&name)
                            },
                            name,
                            uris,
                            dir: st.dir.clone(),
                            added_at: now_ms(),
                            ..Default::default()
                        };
                        self.downloads.insert(0, d);
                        self.bind_gid(0, st.gid.clone());
                        0
                    }
                }
            }
        };

        let prev_state = self.downloads[idx].state;
        let d = &mut self.downloads[idx];
        seen.insert(d.id.clone());
        let mut state = State::from_aria2(st.status);
        // A paused download in the waiting list reports "paused"; plain waiting is queued.
        if st.status == DownloadStatus::Waiting {
            state = State::Queued;
        }
        let metadata = st.is_metadata_only();
        // A download restored from aria2's session but not started yet hasn't
        // talked to the server: aria2 reports no path, size or progress until it
        // is resumed. Keep what we stored instead of blanking it out.
        let unresolved = st.bittorrent.is_none()
            && st.total_length == 0
            && st.files.first().is_none_or(|f| f.path.is_empty());
        if !metadata {
            if !unresolved {
                if let Some(name) = st.name() {
                    d.name = name;
                }
            } else if d.name.is_empty() || d.name.contains("://") {
                // No path yet: name it after the URL's file, never the raw URL.
                if let Some(uri) = d.uris.first().cloned().or_else(|| st.name()) {
                    d.name = name_from_uri(&uri);
                }
            }
        }
        if !metadata && !(unresolved && d.total > 0) {
            d.total = st.total_length;
            d.completed = st.completed_length;
            d.files = st
                .files
                .iter()
                .map(|f| FileEntry {
                    index: f.index,
                    path: f.path.clone(),
                    length: f.length,
                    completed: f.completed_length,
                    selected: f.selected,
                })
                .collect();
        }
        if st.bittorrent.is_some() && d.kind == DownloadKind::Http {
            d.kind = DownloadKind::Torrent;
            d.category = Category::Torrents;
        }
        d.uploaded = st.upload_length;
        d.dl_speed = if state == State::Active {
            st.download_speed
        } else {
            0
        };
        d.ul_speed = if state == State::Active {
            st.upload_speed
        } else {
            0
        };
        d.connections = st.connections;
        d.seeders = st.num_seeders;
        d.info_hash = st.info_hash.clone().or(d.info_hash.take());
        if !st.dir.is_empty() {
            d.dir = st.dir.clone();
        }
        d.queue_pos = queue_pos;
        d.error = match state {
            State::Failed => Some(
                st.error_message
                    .clone()
                    .filter(|m| !m.is_empty())
                    .unwrap_or_else(|| {
                        t!("core.engine.aria2_error", code = st.error_code.clone().unwrap_or_default()).into_owned()
                    }),
            ),
            _ => None,
        };
        d.state = state;

        let changed = prev_state != state;
        if changed {
            if state == State::Completed {
                d.finished_at = Some(now_ms());
            }
            let (id, name, err) = (d.id.clone(), d.name.clone(), d.error.clone());
            self.dirty.insert(id.clone());
            self.flush(true);
            // Only notify on real transitions, not on first sight after launch.
            if prev_state.is_live() {
                match state {
                    State::Active if unresolved => {
                        self.pending_start.insert(id, Instant::now());
                    }
                    State::Active => self.emit(Event::Started { id, name }).await,
                    State::Completed => self.emit(Event::Completed { id, name }).await,
                    State::Failed => {
                        self.emit(Event::Failed {
                            id,
                            name,
                            error: err.unwrap_or_default(),
                        })
                        .await
                    }
                    _ => {}
                }
            }
        } else if state == State::Active {
            self.dirty.insert(d.id.clone());
        }

        // Announce a start held back for its name once aria2 has resolved it.
        let d = &self.downloads[idx];
        if let Some(since) = self.pending_start.get(&d.id).copied() {
            let id = d.id.clone();
            if state != State::Active {
                self.pending_start.remove(&id);
            } else if !unresolved || since.elapsed() >= START_NAME_WAIT {
                let name = d.name.clone();
                self.pending_start.remove(&id);
                self.emit(Event::Started { id, name }).await;
            }
        }
    }

    fn forget(&mut self, id: &str) {
        if let Some(i) = self.idx(id) {
            let d = self.downloads.remove(i);
            if let Some(g) = d.gid {
                self.by_gid.remove(&g);
            }
        }
        self.dirty.remove(id);
        self.pending_start.remove(id);
        if let Err(e) = self.store.delete(id) {
            tracing::error!("store delete failed: {e:#}");
        }
    }

    // ---- commands ---------------------------------------------------------

    async fn handle(&mut self, cmd: Command) {
        if let Err(e) = self.handle_inner(cmd).await {
            self.toast(ToastKind::Error, format!("{e:#}")).await;
        }
    }

    fn client(&self) -> anyhow::Result<Client> {
        self.client
            .clone()
            .ok_or_else(|| anyhow::anyhow!("{}", t!("core.engine.not_running")))
    }

    async fn handle_inner(&mut self, cmd: Command) -> anyhow::Result<()> {
        match cmd {
            Command::Add(req) if req.video.is_some() => self.add_video(req)?,
            Command::Add(req) => {
                self.add(req).await?;
            }
            Command::Pause(ids) => {
                let (videos, ids) = self.split_video(ids);
                for id in videos {
                    self.pause_video(&id);
                }
                self.pump_video();
                if ids.is_empty() {
                    return Ok(());
                }
                let c = self.client()?;
                for id in ids {
                    if let Some(d) = self
                        .get(&id)
                        .filter(|d| matches!(d.state, State::Active | State::Queued))
                        && let Some(gid) = d.gid.clone()
                    {
                        self.schedule_paused.remove(&gid);
                        c.pause(&gid).await?;
                    }
                }
            }
            Command::Resume(ids) => {
                let (videos, ids) = self.split_video(ids);
                for id in videos {
                    self.resume_video(&id);
                }
                self.pump_video();
                if ids.is_empty() {
                    return Ok(());
                }
                let c = self.client()?;
                let mut retry = vec![];
                for id in ids {
                    let Some(d) = self.get(&id) else { continue };
                    match (d.state, d.gid.clone()) {
                        (State::Paused, Some(gid)) => {
                            if self.applied.paused {
                                self.schedule_paused.insert(gid);
                            } else {
                                c.unpause(&gid).await?;
                            }
                        }
                        (State::Failed, _) => retry.push(id),
                        _ => {}
                    }
                }
                if !retry.is_empty() {
                    Box::pin(self.handle_inner(Command::Retry(retry))).await?;
                }
            }
            Command::Retry(ids) => {
                for id in ids {
                    self.retry(&id).await?;
                }
            }
            Command::Remove { ids, delete_files } => {
                for id in ids {
                    self.remove(&id, delete_files).await;
                }
            }
            Command::PauseAll => {
                let videos: Vec<_> = self
                    .downloads
                    .iter()
                    .filter(|d| d.kind == DownloadKind::Video)
                    .map(|d| d.id.clone())
                    .collect();
                for id in videos {
                    self.pause_video(&id);
                }
                self.schedule_paused_video.clear();
                self.schedule_paused.clear();
                self.client()?.pause_all().await?;
            }
            Command::ResumeAll => {
                if self.applied.paused {
                    self.toast(ToastKind::Info, t!("core.engine.schedule_paused"))
                        .await;
                } else {
                    let videos: Vec<_> = self
                        .downloads
                        .iter()
                        .filter(|d| d.kind == DownloadKind::Video && d.state == State::Paused)
                        .map(|d| d.id.clone())
                        .collect();
                    for id in videos {
                        self.resume_video(&id);
                    }
                    self.pump_video();
                    self.client()?.unpause_all().await?;
                }
            }
            Command::ClearFinished => {
                let ids: Vec<_> = self
                    .downloads
                    .iter()
                    .filter(|d| matches!(d.state, State::Completed | State::Removed))
                    .map(|d| (d.id.clone(), d.gid.clone()))
                    .collect();
                for (id, gid) in ids {
                    if let (Some(c), Some(g)) = (&self.client, gid) {
                        let _ = c.remove_download_result(&g).await;
                    }
                    self.forget(&id);
                }
            }
            Command::SetSpeedLimit { id, limit } => {
                let Some(i) = self.idx(&id) else {
                    return Ok(());
                };
                if let Some(gid) = self.downloads[i].gid.clone()
                    && self.downloads[i].state.is_live()
                {
                    let mut o = Options::new();
                    o.insert("max-download-limit".into(), s(limit.unwrap_or(0)));
                    self.client()?.change_option(&gid, &o).await?;
                }
                self.downloads[i].speed_limit = limit.filter(|l| *l > 0);
                self.dirty.insert(id);
                self.flush(true);
            }
            Command::SetCategory { id, category } => {
                if let Some(i) = self.idx(&id) {
                    self.downloads[i].category = category;
                    self.dirty.insert(id);
                    self.flush(true);
                }
            }
            Command::Move { id, pos, absolute } => {
                if let Some(gid) = self.get(&id).and_then(|d| d.gid.clone()) {
                    self.client()?
                        .change_position(&gid, pos, if absolute { "POS_SET" } else { "POS_CUR" })
                        .await?;
                }
            }
            Command::SelectFiles { id, indexes } => {
                if let Some(gid) = self.get(&id).and_then(|d| d.gid.clone()) {
                    let list = indexes
                        .iter()
                        .map(u64::to_string)
                        .collect::<Vec<_>>()
                        .join(",");
                    let mut o = Options::new();
                    o.insert("select-file".into(), s(list));
                    self.client()?.change_option(&gid, &o).await?;
                }
            }
            Command::RequestDetails(id) => self.details(&id).await?,
            Command::UpdateSettings(new) => self.update_settings(*new).await?,
            Command::UpdateYtdlp => {
                let (tools, paths, tx) = (self.tools.clone(), self.paths.clone(), self.update_tx.clone());
                self.toast(ToastKind::Info, t!("core.engine.updating_ytdlp")).await;
                tokio::task::spawn_blocking(move || {
                    let res = video::update_ytdlp(&tools, &paths).map_err(|e| format!("{e:#}"));
                    let _ = tx.send_blocking(res);
                });
            }
            Command::SetVisible(v) => self.visible = v,
            Command::AnswerPair { id, allow } => {
                // The first answer wins; closing the dialog afterwards is a no-op.
                if let Some(reply) = self.pending_pairs.remove(&id) {
                    let _ = reply.send(allow);
                }
            }
            // Routed to the updater in `Engine::start`.
            Command::AppUpdate(_) | Command::Shutdown => {}
        }
        Ok(())
    }

    fn target_dir(&self, category: Category, explicit: Option<PathBuf>) -> PathBuf {
        explicit.unwrap_or_else(|| self.settings.dir_for(category))
    }

    /// Adds the request's downloads and returns their ids.
    async fn add(&mut self, req: AddRequest) -> anyhow::Result<Vec<DownloadId>> {
        let c = self.client()?;
        let mut headers = req.headers.clone();
        if let Some(r) = req.referer.as_ref().filter(|r| !r.is_empty()) {
            headers.push(format!("Referer: {r}"));
        }
        if let Some(ua) = req.user_agent.as_ref().filter(|r| !r.is_empty()) {
            headers.push(format!("User-Agent: {ua}"));
        }

        let mut jobs: Vec<(Vec<String>, DownloadKind)> = vec![];
        if req.torrent.is_some() {
            jobs.push((
                vec![],
                if req.metalink {
                    DownloadKind::Metalink
                } else {
                    DownloadKind::Torrent
                },
            ));
        }
        for uri in req.uris.iter().map(|u| u.trim()).filter(|u| !u.is_empty()) {
            let kind = if uri.starts_with("magnet:") {
                DownloadKind::Magnet
            } else {
                DownloadKind::Http
            };
            jobs.push((vec![uri.to_string()], kind));
        }
        if jobs.is_empty() {
            anyhow::bail!("{}", t!("core.engine.nothing_to_download"));
        }
        let single = jobs.len() == 1;

        let mut added = vec![];
        for (uris, kind) in jobs {
            let name = match (&req.filename, uris.first()) {
                (Some(f), _) if single && !f.is_empty() => f.clone(),
                (_, Some(u)) => name_from_uri(u),
                _ => "torrent".into(),
            };
            let category = req.category.unwrap_or_else(|| match kind {
                DownloadKind::Torrent | DownloadKind::Magnet => Category::Torrents,
                _ => Category::from_name(&name),
            });
            let dir = self.target_dir(category, req.dir.clone());
            let mut o = Options::new();
            o.insert("dir".into(), s(dir.display()));
            if single && let Some(f) = req.filename.as_ref().filter(|f| !f.is_empty()) {
                o.insert("out".into(), s(safe_filename(f)));
            }
            if !headers.is_empty() {
                o.insert("header".into(), json!(headers));
            }
            let paused = req.start_paused || self.applied.paused;
            if paused {
                o.insert("pause".into(), s("true"));
            }
            if let Some(n) = req.connections {
                o.insert("split".into(), s(n.clamp(1, 64)));
                o.insert("max-connection-per-server".into(), s(n.clamp(1, 16)));
            }
            if let Some(l) = req.speed_limit {
                o.insert("max-download-limit".into(), s(l));
            }
            if kind == DownloadKind::Torrent && !req.select_files.is_empty() {
                let list: Vec<String> = req.select_files.iter().map(u64::to_string).collect();
                o.insert("select-file".into(), s(list.join(",")));
            }
            if single
                && kind == DownloadKind::Http
                && let Some(c) = req.checksum.as_ref().filter(|c| !c.is_empty())
            {
                o.insert("checksum".into(), s(c));
            }
            if let Some(r) = req.seed_ratio {
                o.insert("seed-ratio".into(), s(format!("{:.2}", r.max(0.0))));
            }
            if req.pause_metadata && kind == DownloadKind::Magnet {
                o.insert("pause-metadata".into(), s("true"));
            }

            let gids = match (&req.torrent, kind) {
                (Some(bytes), DownloadKind::Metalink) => c.add_metalink(bytes, &o).await?,
                (Some(bytes), DownloadKind::Torrent) => vec![c.add_torrent(bytes, &[], &o).await?],
                _ => vec![c.add_uri(&uris, &o, None).await?],
            };
            for gid in gids {
                if paused && !req.start_paused {
                    self.schedule_paused.insert(gid.clone());
                }
                let d = Download {
                    id: uuid::Uuid::new_v4().to_string(),
                    kind,
                    name: name.clone(),
                    uris: uris.clone(),
                    dir: dir.display().to_string(),
                    state: if paused { State::Paused } else { State::Queued },
                    category,
                    added_at: now_ms(),
                    headers: headers.clone(),
                    speed_limit: req.speed_limit,
                    ..Default::default()
                };
                self.store.upsert(&d)?;
                added.push(d.id.clone());
                self.emit_now(Event::Added { id: d.id.clone(), name: d.name.clone() });
                self.downloads.insert(0, d);
                self.bind_gid(0, gid);
            }
        }
        Ok(added)
    }

    async fn retry(&mut self, id: &str) -> anyhow::Result<()> {
        if self.get(id).is_some_and(|d| d.kind == DownloadKind::Video) {
            self.resume_video(id);
            self.pump_video();
            return Ok(());
        }
        let c = self.client()?;
        let Some(i) = self.idx(id) else { return Ok(()) };
        let d = self.downloads[i].clone();
        if d.state.is_live() {
            return Ok(());
        }
        if let Some(g) = &d.gid {
            let _ = c.remove_download_result(g).await;
        }
        let mut uris = d.uris.clone();
        if uris.is_empty()
            && let Some(h) = &d.info_hash
        {
            uris.push(format!("magnet:?xt=urn:btih:{h}&dn={}", d.name));
        }
        if uris.is_empty() {
            anyhow::bail!("{}", t!("core.engine.cant_retry", name = d.name));
        }
        let mut o = Options::new();
        o.insert("dir".into(), s(&d.dir));
        if d.kind == DownloadKind::Http {
            o.insert("out".into(), s(&d.name));
        }
        if !d.headers.is_empty() {
            o.insert("header".into(), json!(d.headers));
        }
        if let Some(l) = d.speed_limit {
            o.insert("max-download-limit".into(), s(l));
        }
        let gid = c.add_uri(&uris, &o, None).await?;
        let d = &mut self.downloads[i];
        d.state = State::Queued;
        d.error = None;
        d.finished_at = None;
        self.bind_gid(i, gid);
        self.dirty.insert(id.to_string());
        self.flush(true);
        Ok(())
    }

    async fn remove(&mut self, id: &str, delete_files: bool) {
        let Some(d) = self.get(id).cloned() else {
            return;
        };
        if d.kind == DownloadKind::Video {
            if let Some((_, job)) = self.video_jobs.remove(id) {
                job.stop();
            }
            self.forget(id);
            if delete_files {
                let paths = video_removable_paths(&d);
                tokio::spawn(async move {
                    // Give yt-dlp time to exit and close its files.
                    tokio::time::sleep(Duration::from_millis(1500)).await;
                    let existing: Vec<_> = paths.into_iter().filter(|p| p.exists()).collect();
                    if !existing.is_empty()
                        && let Err(e) = trash::delete_all(&existing)
                    {
                        tracing::warn!("could not move files to trash: {e}");
                    }
                });
            }
            self.pump_video();
            return;
        }
        if let (Some(c), Some(gid)) = (self.client.clone(), d.gid.clone()) {
            if d.state.is_live() {
                let _ = c.force_remove(&gid).await;
            }
            let _ = c.remove_download_result(&gid).await;
            // forceRemove is asynchronous; clear the result once aria2 has stopped it.
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(500)).await;
                let _ = c.remove_download_result(&gid).await;
            });
        }
        self.forget(id);
        if delete_files {
            let paths = removable_paths(&d);
            tokio::spawn(async move {
                // Give aria2 a moment to close file handles.
                tokio::time::sleep(Duration::from_millis(700)).await;
                let existing: Vec<_> = paths.into_iter().filter(|p| p.exists()).collect();
                if !existing.is_empty()
                    && let Err(e) = trash::delete_all(&existing)
                {
                    tracing::warn!("could not move files to trash: {e}");
                }
            });
        }
    }

    async fn details(&mut self, id: &str) -> anyhow::Result<()> {
        let Some(d) = self.get(id).cloned() else {
            return Ok(());
        };
        let mut details = Details {
            id: d.id.clone(),
            ..Default::default()
        };
        if let (Some(c), Some(gid)) = (self.client.clone(), d.gid.clone()) {
            let live = d.state == State::Active;
            if live && matches!(d.kind, DownloadKind::Torrent | DownloadKind::Magnet) {
                details.peers = c.get_peers(&gid).await.unwrap_or_default();
            }
            if live && d.kind == DownloadKind::Http {
                details.servers = c
                    .get_servers(&gid)
                    .await
                    .unwrap_or_default()
                    .into_iter()
                    .flat_map(|s| s.servers)
                    .collect();
            }
            if let Ok(st) = c.tell_status(&gid, Some(&["bittorrent", "bitfield", "numPieces", "pieceLength"])).await {
                if let Some(bt) = st.bittorrent {
                    details.trackers = bt.announce_list.into_iter().flatten().collect();
                }
                details.num_pieces = st.num_pieces;
                details.bitfield = st.bitfield.as_deref().and_then(crate::model::decode_bitfield).unwrap_or_default();
            }
            if let Ok(opts) = c.get_option(&gid).await {
                details.options = opts
                    .into_iter()
                    .map(|(k, v)| {
                        (
                            k,
                            v.as_str()
                                .map(str::to_owned)
                                .unwrap_or_else(|| v.to_string()),
                        )
                    })
                    .collect();
                details.max_connections = details.options.iter().find(|(k, _)| k == "split").and_then(|(_, v)| v.parse().ok());
            }
        }
        self.emit(Event::Details(Box::new(details))).await;
        Ok(())
    }

    async fn update_settings(&mut self, new: Settings) -> anyhow::Result<()> {
        new.save(&self.paths.settings())?;
        let video_changed = new.video != self.settings.video;
        self.settings = new;
        if video_changed {
            self.refresh_tools().await;
            self.pump_video();
        }
        if let Some(c) = &self.client {
            let opts: Options = self
                .settings
                .aria2_global_options()
                .into_iter()
                .map(|(k, v)| (k, s(v)))
                .collect();
            c.change_global_option(&opts).await?;
        }
        self.ensure_bridge().await;
        self.apply_schedule(true).await;
        self.emit(Event::SettingsChanged(Box::new(self.settings.clone())))
            .await;
        Ok(())
    }

    // ---- schedule ---------------------------------------------------------

    async fn apply_schedule(&mut self, force: bool) {
        let Some(c) = self.client.clone() else { return };
        let eff = schedule::evaluate(
            &self.settings.schedule,
            self.settings.max_download_limit,
            self.settings.max_upload_limit,
            chrono::Local::now().naive_local(),
        );
        if force || eff.down != self.applied.down || eff.up != self.applied.up {
            let mut o = Options::new();
            o.insert("max-overall-download-limit".into(), s(eff.down));
            o.insert("max-overall-upload-limit".into(), s(eff.up));
            if let Err(e) = c.change_global_option(&o).await {
                tracing::warn!("failed to apply limits: {e}");
            }
        }
        if eff.paused && !self.applied.paused {
            for d in &self.downloads {
                if matches!(d.state, State::Active | State::Queued)
                    && let Some(g) = &d.gid
                    && c.pause(g).await.is_ok()
                {
                    self.schedule_paused.insert(g.clone());
                }
            }
            let videos: Vec<_> = self
                .downloads
                .iter()
                .filter(|d| d.kind == DownloadKind::Video && matches!(d.state, State::Active | State::Queued))
                .map(|d| d.id.clone())
                .collect();
            for id in videos {
                self.pause_video(&id);
                self.schedule_paused_video.insert(id);
            }
            self.toast(
                ToastKind::Info,
                t!("core.engine.paused_by_schedule", rule = eff.label.clone().unwrap_or_default()),
            )
            .await;
        } else if !eff.paused && self.applied.paused {
            for g in std::mem::take(&mut self.schedule_paused) {
                let _ = c.unpause(&g).await;
            }
            for id in std::mem::take(&mut self.schedule_paused_video) {
                self.resume_video(&id);
            }
            self.toast(ToastKind::Info, t!("core.engine.schedule_ended"))
                .await;
        }
        self.schedule_label = eff.label.clone();
        self.applied = eff;
        self.pump_video();
    }

    // ---- video (yt-dlp) ---------------------------------------------------

    async fn refresh_tools(&mut self) {
        let (video, paths) = (self.settings.video.clone(), self.paths.clone());
        if let Ok(tools) = tokio::task::spawn_blocking(move || Tools::resolve(&video, &paths)).await {
            tracing::info!(?tools, "video tools");
            self.tools = tools;
        }
    }

    async fn updated(&mut self, res: Result<String, String>) {
        self.refresh_tools().await;
        match res {
            Ok(msg) => self.toast(ToastKind::Success, msg).await,
            Err(e) => self.toast(ToastKind::Error, e).await,
        }
        self.publish().await;
    }

    /// Splits ids into video downloads and aria2 ones.
    fn split_video(&self, ids: Vec<DownloadId>) -> (Vec<DownloadId>, Vec<DownloadId>) {
        ids.into_iter()
            .partition(|id| self.get(id).is_some_and(|d| d.kind == DownloadKind::Video))
    }

    fn add_video(&mut self, req: AddRequest) -> anyhow::Result<()> {
        let mut meta = req.video.clone().unwrap_or_default();
        let Some(uri) = req.uris.iter().map(|u| u.trim()).find(|u| !u.is_empty()) else {
            anyhow::bail!("{}", t!("core.engine.nothing_to_download"));
        };
        let category = req.category.unwrap_or(Category::Video);
        let dir = self.target_dir(category, req.dir.clone());
        let filename = req.filename.as_deref().map(str::trim).filter(|f| !f.is_empty());
        meta.filename = filename.map(safe_filename);
        let d = Download {
            id: uuid::Uuid::new_v4().to_string(),
            kind: DownloadKind::Video,
            name: filename.map_or_else(|| name_from_uri(uri), str::to_owned),
            uris: vec![uri.to_string()],
            dir: dir.display().to_string(),
            state: if req.start_paused { State::Paused } else { State::Queued },
            category,
            added_at: now_ms(),
            total: meta.est_size.unwrap_or(0),
            speed_limit: req.speed_limit,
            video: Some(meta),
            ..Default::default()
        };
        self.store.upsert(&d)?;
        self.emit_now(Event::Added { id: d.id.clone(), name: d.name.clone() });
        self.downloads.insert(0, d);
        self.pump_video();
        Ok(())
    }

    /// Starts queued video downloads, oldest first, up to the concurrency limit.
    fn pump_video(&mut self) {
        if self.applied.paused {
            return;
        }
        let max = self.settings.video.max_concurrent.max(1) as usize;
        while self.video_jobs.len() < max {
            let next = self
                .downloads
                .iter()
                .enumerate()
                .filter(|(_, d)| {
                    d.kind == DownloadKind::Video
                        && d.state == State::Queued
                        && !self.video_jobs.contains_key(&d.id)
                })
                .min_by_key(|(_, d)| d.added_at)
                .map(|(i, _)| i);
            let Some(i) = next else { break };
            self.start_video(i);
        }
    }

    fn start_video(&mut self, i: usize) {
        let d = &self.downloads[i];
        let meta = d.video.clone().unwrap_or_default();
        let spec = JobSpec {
            url: d.uris.first().cloned().unwrap_or_default(),
            dir: PathBuf::from(&d.dir),
            filename: meta.filename.clone(),
            selector: if meta.selector.is_empty() {
                "bv*+ba/b".into()
            } else {
                meta.selector.clone()
            },
            audio_format: meta.audio_format.clone(),
            speed_limit: d.speed_limit,
            est_size: meta.est_size,
            common: video::args_for(&self.tools, &self.settings),
        };
        self.next_job += 1;
        let tag = (d.id.clone(), self.next_job);
        let res = job::spawn(&self.tools, &spec, tag.clone(), self.video_tx.clone());
        let d = &mut self.downloads[i];
        match res {
            Ok(handle) => {
                self.video_jobs.insert(tag.0, (tag.1, handle));
                d.state = State::Active;
                d.error = None;
                d.note = None;
                let _ = self.ev.try_send(Event::Started { id: d.id.clone(), name: d.name.clone() });
            }
            Err(e) => {
                d.state = State::Failed;
                d.error = Some(format!("{e:#}"));
            }
        }
        self.dirty.insert(d.id.clone());
    }

    /// Stops a video download; call [`Self::pump_video`] afterwards to fill the slot.
    fn pause_video(&mut self, id: &str) {
        if let Some((_, job)) = self.video_jobs.remove(id) {
            job.stop();
        }
        if let Some(i) = self.idx(id) {
            let d = &mut self.downloads[i];
            if matches!(d.state, State::Active | State::Queued) {
                d.state = State::Paused;
                d.dl_speed = 0;
                d.note = None;
                self.dirty.insert(id.to_string());
            }
        }
    }

    /// Queues a paused or failed video download; [`Self::pump_video`] starts it.
    fn resume_video(&mut self, id: &str) {
        if let Some(i) = self.idx(id) {
            let d = &mut self.downloads[i];
            if matches!(d.state, State::Paused | State::Failed) {
                d.state = State::Queued;
                d.error = None;
                d.finished_at = None;
                self.dirty.insert(id.to_string());
            }
        }
    }

    fn stop_all_video(&mut self) {
        for (_, (_, job)) in self.video_jobs.drain() {
            job.stop();
        }
    }

    async fn on_video(&mut self, ((id, generation), ev): (VideoTag, JobEvent)) {
        if self.video_jobs.get(&id).map(|(g, _)| *g) != Some(generation) {
            return;
        }
        let Some(i) = self.idx(&id) else { return };
        let d = &mut self.downloads[i];
        match ev {
            JobEvent::Progress { downloaded, total, speed, note, partial } => {
                d.completed = downloaded;
                d.total = total;
                d.dl_speed = speed;
                d.note = note;
                if let Some(p) = partial
                    && let Some(meta) = d.video.as_mut()
                    && !meta.partials.contains(&p)
                {
                    meta.partials.push(p);
                }
                self.dirty.insert(id);
                return;
            }
            JobEvent::Finished { path } => {
                self.video_jobs.remove(&id);
                d.state = State::Completed;
                d.finished_at = Some(now_ms());
                if let Some(p) = path {
                    let len = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(d.total);
                    if let Some(n) = p.file_name() {
                        d.name = n.to_string_lossy().into_owned();
                    }
                    d.total = len;
                    d.files = vec![FileEntry {
                        index: 1,
                        path: p.display().to_string(),
                        length: len,
                        completed: len,
                        selected: true,
                    }];
                }
                d.completed = d.total;
                d.error = None;
            }
            JobEvent::Failed(msg) => {
                self.video_jobs.remove(&id);
                d.state = State::Failed;
                d.error = Some(msg);
            }
        }
        d.dl_speed = 0;
        d.note = None;
        let (name, state, err) = (d.name.clone(), d.state, d.error.clone());
        self.dirty.insert(id.clone());
        self.flush(true);
        match state {
            State::Completed => self.emit(Event::Completed { id, name }).await,
            _ => {
                self.emit(Event::Failed { id, name, error: err.unwrap_or_default() })
                    .await
            }
        }
        self.pump_video();
        self.publish().await;
    }

    // ---- browser bridge ---------------------------------------------------

    async fn ensure_bridge(&mut self) {
        let want = self.settings.bridge.clone();
        let same = self
            .bridge
            .as_ref()
            .is_some_and(|(_, cfg)| cfg.port == want.port && cfg.token == want.token);
        if want.enabled && same {
            return;
        }
        if let Some((b, _)) = self.bridge.take() {
            b.stop();
        }
        if !want.enabled {
            return;
        }
        match yadm_bridge::start(
            BridgeConfig {
                port: want.port,
                token: want.token.clone(),
            },
            self.bridge_tx.clone(),
        )
        .await
        {
            Ok(b) => self.bridge = Some((b, want)),
            Err(e) => {
                self.toast(
                    ToastKind::Error,
                    t!("core.engine.bridge_unavailable", port = want.port, error = e),
                )
                .await
            }
        }
    }

    /// Handles a browser hand-off; returns the download's id when it was
    /// started right away, so the extension can report when it finishes.
    async fn browser_request(&mut self, r: BrowserRequest) -> Option<DownloadId> {
        let mut headers = r.headers.clone();
        if let Some(c) = r.cookies.as_ref().filter(|c| !c.is_empty()) {
            headers.push(format!("Cookie: {c}"));
        }
        let req = AddRequest {
            uris: vec![r.url.clone()],
            filename: r.filename.clone().map(|f| {
                std::path::Path::new(&f)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or(f)
            }),
            headers,
            referer: r.referrer.clone(),
            user_agent: r.user_agent.clone(),
            ..Default::default()
        };
        let action = r.action.unwrap_or(self.settings.bridge.on_download);
        if action == BrowserAction::Ask {
            self.emit(Event::BrowserRequest(req)).await;
            return None;
        }
        let id = match self.add(req).await {
            Ok(ids) => ids.into_iter().next(),
            Err(e) => {
                self.toast(ToastKind::Error, format!("{e:#}")).await;
                return None;
            }
        };
        let id = id?;
        if action == BrowserAction::Now {
            // Ahead of anything already waiting, so it starts as soon as a slot frees.
            self.handle(Command::Move { id: id.clone(), pos: 0, absolute: true })
                .await;
        }
        self.sync().await;
        (action == BrowserAction::Now).then_some(id)
    }

    /// Where the given downloads stand, for the extension's notifications.
    fn browser_status(&self, ids: Vec<String>) -> Vec<HandoffStatus> {
        ids.into_iter()
            .map(|id| match self.get(&id) {
                Some(d) => HandoffStatus {
                    state: match d.state {
                        State::Active => "active",
                        State::Queued => "queued",
                        State::Paused => "paused",
                        State::Failed => "failed",
                        State::Completed => "completed",
                        State::Removed => "removed",
                    }
                    .into(),
                    name: d.name.clone(),
                    error: d.error.clone(),
                    id,
                },
                None => HandoffStatus {
                    id,
                    name: String::new(),
                    state: "removed".into(),
                    error: None,
                },
            })
            .collect()
    }
}

/// Makes a user- or browser-supplied name valid on this OS (Windows rejects
/// `<>:"/\\|?*`, control characters, trailing dots/spaces and device names
/// like `CON`), so aria2 doesn't fail to create the file.
fn safe_filename(name: &str) -> String {
    let bad = |c: char| c.is_control() || c == '/' || (cfg!(windows) && matches!(c, '<' | '>' | ':' | '"' | '\\' | '|' | '?' | '*'));
    let mut out: String = name.chars().map(|c| if bad(c) { '_' } else { c }).collect();
    if cfg!(windows) {
        out.truncate(out.trim_end_matches(['.', ' ']).len());
        let stem = out.split('.').next().unwrap_or_default().to_ascii_uppercase();
        let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.as_bytes()[3].is_ascii_digit());
        if reserved {
            out.insert(0, '_');
        }
    }
    if out.is_empty() { "download".into() } else { out }
}

/// Files to trash for a removed download: its files, aria2 control files,
/// and the top-level torrent folder when it lives inside the download dir.
fn removable_paths(d: &Download) -> Vec<PathBuf> {
    let mut out = vec![];
    let dir = PathBuf::from(&d.dir);
    if d.files.len() > 1 {
        let root = dir.join(&d.name);
        if !d.name.is_empty() && root.starts_with(&dir) && root != dir {
            out.push(root.clone());
            out.push(PathBuf::from(format!("{}.aria2", root.display())));
            return out;
        }
    }
    for f in &d.files {
        if f.path.is_empty() || f.path.starts_with("[METADATA]") {
            continue;
        }
        let p = PathBuf::from(&f.path);
        out.push(PathBuf::from(format!("{}.aria2", p.display())));
        out.push(p);
    }
    // No file list yet (never started, or restored before aria2 resolved it):
    // the partial file sits at <dir>/<name>, next to its .aria2 control file.
    if out.is_empty()
        && !d.dir.is_empty()
        && !d.name.is_empty()
        && !d.name.contains(['/', '\\'])
        && d.name != ".."
        && d.name != "."
    {
        let p = dir.join(&d.name);
        out.push(PathBuf::from(format!("{}.aria2", p.display())));
        out.push(p);
    }
    out
}

/// Files to trash for a removed video download: the result and yt-dlp's
/// partial and intermediate files.
fn video_removable_paths(d: &Download) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = d.local_path().into_iter().collect();
    let dir = PathBuf::from(&d.dir);
    for p in d.video.iter().flat_map(|m| &m.partials) {
        let p = PathBuf::from(p);
        // Only ever touch files inside the download folder.
        if !p.starts_with(&dir) || p.components().any(|c| c == std::path::Component::ParentDir) {
            continue;
        }
        for ext in [".part", ".ytdl"] {
            out.push(PathBuf::from(format!("{}{ext}", p.display())));
        }
        out.push(p);
    }
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filenames() {
        assert_eq!(safe_filename("a/b.zip"), "a_b.zip");
        assert_eq!(safe_filename(""), "download");
        if cfg!(windows) {
            assert_eq!(safe_filename("what?: \"x\".zip. "), "what__ _x_.zip");
            assert_eq!(safe_filename("con.txt"), "_con.txt");
            assert_eq!(safe_filename("COM1"), "_COM1");
            assert_eq!(safe_filename("console.txt"), "console.txt");
        } else {
            assert_eq!(safe_filename("what?.zip"), "what?.zip");
        }
    }

    #[test]
    fn names() {
        assert_eq!(
            name_from_uri("https://x.org/a/My%20File.zip?x=1"),
            "My File.zip"
        );
        assert_eq!(name_from_uri("https://x.org/"), "x.org");
        assert_eq!(
            name_from_uri("magnet:?xt=urn:btih:abcdef0123456789&dn=Ubuntu+ISO"),
            "Ubuntu ISO"
        );
        assert_eq!(
            name_from_uri("magnet:?xt=urn:btih:abcdef0123456789"),
            "Magnet abcdef012345"
        );
    }

    #[test]
    fn removable() {
        let d = Download {
            dir: "/dl".into(),
            name: "show".into(),
            files: vec![
                FileEntry {
                    path: "/dl/show/a".into(),
                    ..Default::default()
                },
                FileEntry {
                    path: "/dl/show/b".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        assert_eq!(
            removable_paths(&d),
            vec![PathBuf::from("/dl/show"), PathBuf::from("/dl/show.aria2")]
        );
        let d = Download {
            dir: "/dl".into(),
            files: vec![FileEntry {
                path: "/dl/a.zip".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert_eq!(
            removable_paths(&d),
            vec![PathBuf::from("/dl/a.zip.aria2"), PathBuf::from("/dl/a.zip")]
        );
        // No file list yet: fall back to <dir>/<name>, but never outside dir.
        let d = Download { dir: "/dl".into(), name: "movie.mkv".into(), ..Default::default() };
        assert_eq!(
            removable_paths(&d),
            vec![PathBuf::from("/dl/movie.mkv.aria2"), PathBuf::from("/dl/movie.mkv")]
        );
        let d = Download { dir: "/dl".into(), name: "../etc".into(), ..Default::default() };
        assert!(removable_paths(&d).is_empty());
    }
}
