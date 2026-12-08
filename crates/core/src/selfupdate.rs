//! Self-update: finds new YADM releases on GitHub, downloads the build for
//! this platform, checks it against the release's `SHA256SUMS`, and hands the
//! app a helper script that swaps the files once YADM has quit, then starts
//! the new version.
//!
//! It runs as its own task on the engine runtime and doesn't use aria2, so it
//! still works when aria2 is the thing that's broken.

use crate::model::Event;
use crate::paths::Paths;
use crate::settings::Settings;
use anyhow::{Context, Result, anyhow, bail};
use rust_i18n::t;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::sync::watch;

/// The running version.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const LATEST_URL: &str = "https://api.github.com/repos/amovah/yadm/releases/latest";
const SUMS_NAME: &str = "SHA256SUMS";
/// Automatic checks run at most this often.
const CHECK_EVERY: Duration = Duration::from_secs(24 * 3600);
/// The first automatic check waits this long after start.
const FIRST_CHECK: Duration = Duration::from_secs(30);
const PROGRESS_EVERY: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Asset {
    pub name: String,
    pub url: String,
    pub size: u64,
}

/// A release newer than the running version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub version: String,
    /// The release page on GitHub.
    pub notes_url: String,
    /// The build for this platform, if there is one and it can be installed here.
    pub asset: Option<Asset>,
    pub sums: Option<Asset>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub enum UpdateStatus {
    #[default]
    Idle,
    Checking,
    /// Unix seconds of the check.
    UpToDate { checked_at: i64 },
    Available {
        release: Release,
        /// Why this copy can't update itself (open the release page instead).
        manual_only: Option<String>,
        /// Found by an automatic check and not announced before: notify.
        announce: bool,
    },
    Downloading { version: String, done: u64, total: Option<u64> },
    /// Downloaded and verified; restart to apply.
    Ready { version: String },
    Error { message: String, release: Option<Release> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateCommand {
    Check { manual: bool },
    Download,
    /// Don't announce the available version again.
    Skip,
    /// Write the helper that installs the ready update; answered with [`Event::AppUpdateApply`].
    Apply,
}

/// Run this program detached, then quit: it waits for YADM to exit,
/// installs the update and starts YADM again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyLaunch {
    pub program: PathBuf,
    pub args: Vec<String>,
}

/// What the helper wrote after the last update attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplyResult {
    pub ok: bool,
    pub version: String,
    #[serde(default)]
    pub detail: String,
}

// ---- GitHub ---------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct GhRelease {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

impl GhRelease {
    fn asset(&self, name: &str) -> Option<Asset> {
        self.assets.iter().find(|a| a.name == name).map(|a| Asset {
            name: a.name.clone(),
            url: a.browser_download_url.clone(),
            size: a.size,
        })
    }
}

fn parse_release(json: &str) -> Result<GhRelease> {
    Ok(serde_json::from_str(json)?)
}

/// The version of `tag` if it's a stable release newer than `current`.
pub fn newer(current: &str, tag: &str) -> Option<semver::Version> {
    let v = semver::Version::parse(tag.trim().trim_start_matches('v')).ok()?;
    let cur = semver::Version::parse(current).ok()?;
    (v.pre.is_empty() && v > cur).then_some(v)
}

// ---- where YADM is installed ----------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallKind {
    /// `…/YADM.app`.
    MacBundle { app: PathBuf },
    /// The unpacked Linux tarball.
    LinuxDir { dir: PathBuf },
    /// Installed with the Inno Setup installer.
    WinInstalled { dir: PathBuf },
    /// The unpacked Windows zip.
    WinPortable { dir: PathBuf },
    /// Can't update itself (a dev build, a copied binary…).
    Unmanaged,
}

/// How the executable at `exe` was installed, on `os` (`std::env::consts::OS`).
pub fn detect_install(exe: &Path, os: &str) -> InstallKind {
    match os {
        "macos" => {
            let app = exe.parent().and_then(Path::parent).and_then(Path::parent);
            match app {
                Some(app)
                    if app.extension().is_some_and(|e| e == "app")
                        && exe.parent().is_some_and(|p| p.ends_with("Contents/MacOS"))
                        // Gatekeeper runs quarantined apps from a read-only copy.
                        && !app.to_string_lossy().contains("/AppTranslocation/") =>
                {
                    InstallKind::MacBundle { app: app.to_path_buf() }
                }
                _ => InstallKind::Unmanaged,
            }
        }
        "linux" | "windows" => {
            let Some(dir) = exe.parent() else { return InstallKind::Unmanaged };
            // What the release archives ship next to the binary.
            if !dir.join("extension").join("manifest.json").is_file() || !dir.join("licenses").is_dir() {
                return InstallKind::Unmanaged;
            }
            let dir = dir.to_path_buf();
            match os {
                "linux" => InstallKind::LinuxDir { dir },
                _ if dir.join("unins000.exe").is_file() => InstallKind::WinInstalled { dir },
                _ => InstallKind::WinPortable { dir },
            }
        }
        _ => InstallKind::Unmanaged,
    }
}

/// The release asset for this install, e.g. `YADM-0.9.0-macos-arm64.zip`.
pub fn asset_name(version: &str, arch: &str, kind: &InstallKind) -> Option<String> {
    let a = match arch {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        _ => return None,
    };
    let suffix = match kind {
        InstallKind::MacBundle { .. } => format!("macos-{a}.zip"),
        InstallKind::LinuxDir { .. } if a == "x64" => "linux-x64.tar.gz".into(),
        InstallKind::WinInstalled { .. } if a == "x64" => "windows-x64-setup.exe".into(),
        InstallKind::WinPortable { .. } if a == "x64" => "windows-x64.zip".into(),
        _ => return None,
    };
    Some(format!("YADM-{version}-{suffix}"))
}

/// Whether files can be created in `dir`.
fn writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".yadm-write-test-{}", std::process::id()));
    let ok = std::fs::File::create(&probe).is_ok();
    let _ = std::fs::remove_file(&probe);
    ok
}

/// Why this install can't update itself, if it can't.
fn manual_reason(kind: &InstallKind) -> Option<String> {
    let blocked = match kind {
        InstallKind::Unmanaged => return Some(t!("core.update.unmanaged").into_owned()),
        // The bundle is renamed inside its folder.
        InstallKind::MacBundle { app } => app.parent().is_none_or(|p| !writable(p)) || !writable(app),
        InstallKind::LinuxDir { dir } | InstallKind::WinPortable { dir } => !writable(dir),
        // The installer asks for admin rights itself.
        InstallKind::WinInstalled { .. } => false,
    };
    blocked.then(|| t!("core.update.not_writable").into_owned())
}

// ---- checksums -------------------------------------------------------------

/// The SHA-256 of `name` in a `sha256sum` listing.
pub fn parse_sums(text: &str, name: &str) -> Option<[u8; 32]> {
    text.lines().find_map(|line| {
        let (hash, file) = line.trim().split_once(char::is_whitespace)?;
        let file = file.trim_start();
        let file = file.strip_prefix('*').unwrap_or(file);
        (file == name).then(|| decode_hash(hash))?
    })
}

fn decode_hash(hex: &str) -> Option<[u8; 32]> {
    if hex.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(hex.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(out)
}

fn sha256_file(path: &Path) -> Result<[u8; 32]> {
    let mut f = std::fs::File::open(path)?;
    let mut h = Sha256::new();
    std::io::copy(&mut f, &mut h)?;
    Ok(h.finalize().into())
}

// ---- helper scripts --------------------------------------------------------

/// What the helper does once YADM has exited.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Plan {
    /// Replace `app` with `new` (a staged `YADM.app` next to it).
    MacSwap { app: PathBuf, new: PathBuf },
    /// Move each entry of `new` into `dir`, keeping the old ones until it worked.
    DirSwap { dir: PathBuf, new: PathBuf },
    /// Run the installer silently.
    WinSetup { dir: PathBuf, setup: PathBuf, all_users: bool },
    /// Copy the unpacked zip over `dir`.
    WinCopy { dir: PathBuf, new: PathBuf },
}

/// `'…'` for sh.
fn sh_quote(p: impl AsRef<std::ffi::OsStr>) -> String {
    format!("'{}'", p.as_ref().to_string_lossy().replace('\'', r"'\''"))
}

/// `'…'` for PowerShell.
fn ps_quote(p: impl AsRef<std::ffi::OsStr>) -> String {
    format!("'{}'", p.as_ref().to_string_lossy().replace('\'', "''"))
}

/// The helper script for `plan`. `stage` is deleted afterwards; `result`
/// receives an [`ApplyResult`].
fn helper_script(plan: &Plan, pid: u32, version: &str, stage: &Path, result: &Path) -> String {
    match plan {
        Plan::MacSwap { .. } | Plan::DirSwap { .. } => sh_script(plan, pid, version, stage, result),
        Plan::WinSetup { .. } | Plan::WinCopy { .. } => ps_script(plan, pid, version, stage, result),
    }
}

fn sh_script(plan: &Plan, pid: u32, version: &str, stage: &Path, result: &Path) -> String {
    let (target, new, swap, launch) = match plan {
        Plan::MacSwap { app, new } => (
            app,
            new,
            r#"rm -rf "$TARGET.old"
mv "$TARGET" "$TARGET.old" || fail "could not move the old app"
if ! mv "$NEW" "$TARGET"; then
  mv "$TARGET.old" "$TARGET"
  fail "could not move the new app into place"
fi
rm -rf "$TARGET.old""#,
            r#"open "$TARGET""#,
        ),
        Plan::DirSwap { dir, new } => (
            dir,
            new,
            r#"OLD="$TARGET/.old-$VERSION"
rm -rf "$OLD"
mkdir "$OLD" || fail "could not write to the install folder"
rollback() {
  for f in "$OLD"/* "$OLD"/.[!.]*; do
    [ -e "$f" ] || continue
    n=$(basename "$f")
    rm -rf "$TARGET/$n"
    mv "$f" "$TARGET/$n"
  done
  rm -rf "$OLD"
}
for f in "$NEW"/* "$NEW"/.[!.]*; do
  [ -e "$f" ] || continue
  n=$(basename "$f")
  if [ -e "$TARGET/$n" ]; then
    mv "$TARGET/$n" "$OLD/$n" || { rollback; fail "could not move $n"; }
  fi
  mv "$f" "$TARGET/$n" || { rollback; fail "could not install $n"; }
done
rm -rf "$OLD""#,
            r#"if command -v setsid >/dev/null 2>&1; then
  setsid "$TARGET/yadm" </dev/null >/dev/null 2>&1 &
else
  nohup "$TARGET/yadm" </dev/null >/dev/null 2>&1 &
fi"#,
        ),
        _ => unreachable!(),
    };
    let (target, new, stage, result) = (sh_quote(target), sh_quote(new), sh_quote(stage), sh_quote(result));
    format!(
        r#"#!/bin/sh
# Installs YADM {version} once the running copy has quit. Written by YADM.
APP_PID={pid}
VERSION={version_q}
TARGET={target}
NEW={new}
STAGE={stage}
RESULT={result}

launch() {{
{launch}
}}
report() {{
  printf '{{"ok":%s,"version":"%s","detail":"%s"}}\n' "$1" "$VERSION" "$2" > "$RESULT"
}}
fail() {{
  report false "$1"
  launch
  exit 1
}}

i=0
while kill -0 "$APP_PID" 2>/dev/null; do
  i=$((i + 1))
  if [ "$i" -gt 300 ]; then report false "YADM did not quit"; exit 1; fi
  sleep 0.2
done
# aria2c may outlive YADM for a moment.
if command -v pgrep >/dev/null 2>&1; then
  i=0
  while pgrep -f "$TARGET/.*aria2c" >/dev/null 2>&1 && [ "$i" -lt 25 ]; do i=$((i + 1)); sleep 0.2; done
  pkill -9 -f "$TARGET/.*aria2c" >/dev/null 2>&1
fi

{swap}
rm -rf "$STAGE"
report true ""
launch
"#,
        version_q = sh_quote(version),
    )
}

fn ps_script(plan: &Plan, pid: u32, version: &str, stage: &Path, result: &Path) -> String {
    let (dir, install) = match plan {
        Plan::WinSetup { dir, setup, all_users } => (
            dir,
            format!(
                r#"try {{
  $p = Start-Process -FilePath {setup} -ArgumentList @('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', '/NOCANCEL', '/SP-', '{scope}') -Wait -PassThru
  if ($p.ExitCode -eq 0) {{ Report $true '' }} else {{ Report $false "The installer exited with code $($p.ExitCode)" }}
}} catch {{ Report $false $_.Exception.Message }}"#,
                setup = ps_quote(setup),
                scope = if *all_users { "/ALLUSERS" } else { "/CURRENTUSER" },
            ),
        ),
        Plan::WinCopy { dir, new } => (
            dir,
            format!(
                r#"& robocopy.exe {new} $Dir /E /MOVE /R:5 /W:1 /NFL /NDL /NJH /NJS /NP | Out-Null
if ($LASTEXITCODE -lt 8) {{ Report $true '' }} else {{ Report $false "robocopy failed with code $LASTEXITCODE" }}"#,
                new = ps_quote(new),
            ),
        ),
        _ => unreachable!(),
    };
    format!(
        r#"# Installs YADM {version} once the running copy has quit. Written by YADM.
$AppPid = {pid}
$Version = {version_q}
$Dir = {dir}
$Stage = {stage}
$Result = {result}

function Report($ok, $detail) {{
  @{{ ok = $ok; version = $Version; detail = "$detail" }} | ConvertTo-Json -Compress | Set-Content -LiteralPath $Result -Encoding UTF8
}}

try {{ Wait-Process -Id $AppPid -Timeout 60 -ErrorAction SilentlyContinue }} catch {{}}
if (Get-Process -Id $AppPid -ErrorAction SilentlyContinue) {{
  Report $false 'YADM did not quit'
  exit 1
}}
# aria2c may outlive YADM for a moment.
for ($i = 0; $i -lt 25; $i++) {{
  $left = Get-Process aria2c -ErrorAction SilentlyContinue | Where-Object {{ $_.Path -like "$Dir\*" }}
  if (-not $left) {{ break }}
  Start-Sleep -Milliseconds 200
}}
Get-Process aria2c -ErrorAction SilentlyContinue | Where-Object {{ $_.Path -like "$Dir\*" }} | Stop-Process -Force -ErrorAction SilentlyContinue

{install}
Remove-Item -LiteralPath $Stage -Recurse -Force -ErrorAction SilentlyContinue
Start-Process -FilePath (Join-Path $Dir 'YADM.exe')
"#,
        version_q = ps_quote(version),
        dir = ps_quote(dir),
        stage = ps_quote(stage),
        result = ps_quote(result),
    )
}

// ---- persisted state -------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct UpdateState {
    /// Unix seconds of the last successful check.
    last_check: i64,
    etag: Option<String>,
    /// The latest release as last seen, for a `304 Not Modified`.
    cached: Option<GhRelease>,
    /// Version the user chose to skip.
    skipped: Option<String>,
    /// Last version a notification announced.
    notified: Option<String>,
}

impl UpdateState {
    fn load(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    fn save(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(tmp, path)?;
        Ok(())
    }
}

/// Reads and removes the helper's report of the last update.
fn take_result(path: &Path) -> Option<ApplyResult> {
    let text = std::fs::read_to_string(path).ok()?;
    let _ = std::fs::remove_file(path);
    // PowerShell 5 writes UTF-8 with a BOM.
    serde_json::from_str(text.trim_start_matches('\u{feff}').trim()).ok()
}

// ---- the updater -----------------------------------------------------------

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

fn http_client(settings: &Settings) -> reqwest::Client {
    let mut b = reqwest::Client::builder()
        .user_agent(format!("YADM/{VERSION} (+https://github.com/amovah/yadm)"))
        .connect_timeout(Duration::from_secs(20))
        .read_timeout(Duration::from_secs(60));
    let proxy = settings.proxy.trim();
    if !proxy.is_empty() {
        let url = if proxy.contains("://") { proxy.to_string() } else { format!("http://{proxy}") };
        match reqwest::Proxy::all(&url) {
            Ok(p) => b = b.proxy(p),
            Err(e) => tracing::warn!("ignoring proxy {url} for updates: {e}"),
        }
    }
    b.build().unwrap_or_else(|_| reqwest::Client::new())
}

/// A downloaded and unpacked update, ready for the helper.
struct Staged {
    version: String,
    plan: Plan,
    /// Deleted by the helper once it's done.
    stage: PathBuf,
}

struct Updater {
    paths: Paths,
    state: UpdateState,
    status: UpdateStatus,
    enabled: bool,
    client: reqwest::Client,
    install: InstallKind,
    /// `std::env::consts::ARCH`, or another for tests.
    arch: &'static str,
    /// GitHub's latest-release endpoint (`YADM_UPDATE_URL` overrides it, for testing).
    latest_url: String,
    ev: async_channel::Sender<Event>,
    staged: Option<Staged>,
}

/// The updater task; ends when `cmds` closes.
pub(crate) async fn run(
    paths: Paths,
    mut settings: watch::Receiver<Settings>,
    cmds: async_channel::Receiver<UpdateCommand>,
    ev: async_channel::Sender<Event>,
) {
    let install = std::env::current_exe()
        .map(|exe| detect_install(&exe, std::env::consts::OS))
        .unwrap_or(InstallKind::Unmanaged);
    let (enabled, client) = {
        let s = settings.borrow_and_update();
        (s.check_for_updates, http_client(&s))
    };
    let mut u = Updater {
        state: UpdateState::load(&paths.update_state()),
        paths,
        status: UpdateStatus::Idle,
        enabled,
        client,
        install,
        arch: std::env::consts::ARCH,
        latest_url: std::env::var("YADM_UPDATE_URL").unwrap_or_else(|_| LATEST_URL.into()),
        ev,
        staged: None,
    };
    u.clean_up();
    if let Some(r) = take_result(&u.paths.updates_dir().join("result.json")) {
        u.emit(Event::AppUpdateResult(r)).await;
    }

    let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + FIRST_CHECK, Duration::from_secs(3600));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            cmd = cmds.recv() => match cmd {
                Ok(cmd) => u.handle(cmd).await,
                Err(_) => break,
            },
            _ = tick.tick() => {
                if u.enabled && now() - u.state.last_check >= CHECK_EVERY.as_secs() as i64 {
                    u.check(false).await;
                }
            }
            changed = settings.changed() => {
                if changed.is_err() {
                    break;
                }
                let s = settings.borrow_and_update().clone();
                u.enabled = s.check_for_updates;
                u.client = http_client(&s);
            }
        }
    }
}

impl Updater {
    async fn emit(&self, e: Event) {
        let _ = self.ev.send(e).await;
    }

    async fn set(&mut self, status: UpdateStatus) {
        self.status = status.clone();
        self.emit(Event::AppUpdate(status)).await;
    }

    fn save_state(&self) {
        if let Err(e) = self.state.save(&self.paths.update_state()) {
            tracing::warn!("saving update state failed: {e:#}");
        }
    }

    /// Deletes downloads of versions that aren't newer than this one.
    fn clean_up(&self) {
        let Ok(entries) = std::fs::read_dir(self.paths.updates_dir()) else { return };
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if e.path().is_dir() && newer(VERSION, &name).is_none() {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
    }

    fn release(&self) -> Option<&Release> {
        match &self.status {
            UpdateStatus::Available { release, .. } => Some(release),
            UpdateStatus::Error { release, .. } => release.as_ref(),
            _ => None,
        }
    }

    async fn handle(&mut self, cmd: UpdateCommand) {
        match cmd {
            UpdateCommand::Check { manual } => self.check(manual).await,
            UpdateCommand::Download => {
                let Some(release) = self.release().cloned() else { return };
                if let Err(e) = self.download(&release).await {
                    tracing::warn!("update download failed: {e:#}");
                    self.set(UpdateStatus::Error { message: format!("{e:#}"), release: Some(release) }).await;
                }
            }
            UpdateCommand::Skip => {
                if let Some(r) = self.release() {
                    self.state.skipped = Some(r.version.clone());
                    self.save_state();
                    self.set(UpdateStatus::Idle).await;
                }
            }
            UpdateCommand::Apply => match self.write_helper(std::process::id()) {
                Ok(launch) => self.emit(Event::AppUpdateApply(launch)).await,
                Err(e) => {
                    let message = format!("{e:#}");
                    self.set(UpdateStatus::Error { message, release: None }).await;
                }
            },
        }
    }

    async fn check(&mut self, manual: bool) {
        // Don't drop a download in progress or a ready update.
        if matches!(self.status, UpdateStatus::Downloading { .. } | UpdateStatus::Ready { .. }) {
            if manual {
                let s = self.status.clone();
                self.set(s).await;
            }
            return;
        }
        if manual {
            self.set(UpdateStatus::Checking).await;
        }
        let gh = match self.fetch_latest().await {
            Ok(gh) => gh,
            Err(e) => {
                tracing::warn!("update check failed: {e:#}");
                if manual {
                    let message = t!("core.update.check_failed", error = format!("{e:#}")).into_owned();
                    self.set(UpdateStatus::Error { message, release: None }).await;
                }
                return;
            }
        };
        self.state.last_check = now();
        let found = (!gh.draft && !gh.prerelease).then(|| newer(VERSION, &gh.tag_name)).flatten();
        let Some(version) = found.map(|v| v.to_string()) else {
            self.save_state();
            self.set(UpdateStatus::UpToDate { checked_at: self.state.last_check }).await;
            return;
        };
        if !manual && self.state.skipped.as_deref() == Some(version.as_str()) {
            self.save_state();
            return;
        }
        let manual_only = manual_reason(&self.install);
        let asset = asset_name(&version, self.arch, &self.install).and_then(|n| gh.asset(&n));
        let sums = gh.asset(SUMS_NAME);
        let manual_only = manual_only
            .or_else(|| asset.is_none().then(|| t!("core.update.no_asset").into_owned()))
            // Nothing to verify the download against: don't install it.
            .or_else(|| sums.is_none().then(|| t!("core.update.no_checksums").into_owned()));
        let announce = !manual && self.state.notified.as_deref() != Some(version.as_str());
        if announce {
            self.state.notified = Some(version.clone());
        }
        self.save_state();
        let release = Release { version, notes_url: gh.html_url.clone(), asset, sums };
        self.set(UpdateStatus::Available { release, manual_only, announce }).await;
    }

    async fn fetch_latest(&mut self) -> Result<GhRelease> {
        let mut req = self.client.get(&self.latest_url).header("Accept", "application/vnd.github+json");
        if let (Some(etag), Some(_)) = (&self.state.etag, &self.state.cached) {
            req = req.header("If-None-Match", etag);
        }
        let res = req.timeout(Duration::from_secs(30)).send().await?;
        if res.status() == reqwest::StatusCode::NOT_MODIFIED
            && let Some(cached) = &self.state.cached
        {
            return Ok(cached.clone());
        }
        if !res.status().is_success() {
            bail!("{}", t!("core.update.http", status = res.status().as_u16()));
        }
        let etag = res.headers().get("etag").and_then(|v| v.to_str().ok()).map(str::to_owned);
        let gh = parse_release(&res.text().await?)?;
        self.state.etag = etag;
        self.state.cached = Some(gh.clone());
        Ok(gh)
    }

    async fn download(&mut self, release: &Release) -> Result<()> {
        if let Some(reason) = manual_reason(&self.install) {
            bail!("{reason}");
        }
        let asset = release.asset.clone().with_context(|| t!("core.update.no_asset"))?;
        let sums = release.sums.clone().with_context(|| t!("core.update.no_checksums"))?;
        let version = release.version.clone();
        self.set(UpdateStatus::Downloading { version: version.clone(), done: 0, total: Some(asset.size).filter(|s| *s > 0) })
            .await;

        let text = self.client.get(&sums.url).send().await?.error_for_status()?.text().await?;
        let expected = parse_sums(&text, &asset.name).with_context(|| t!("core.update.no_checksums"))?;

        let dir = self.paths.updates_dir().join(&version);
        tokio::fs::create_dir_all(&dir).await?;
        let file = dir.join(&asset.name);
        let done = file.is_file() && {
            let f = file.clone();
            tokio::task::spawn_blocking(move || sha256_file(&f)).await?.ok() == Some(expected)
        };
        if !done {
            self.fetch(&asset, &file, &version).await?;
            let f = file.clone();
            let got = tokio::task::spawn_blocking(move || sha256_file(&f)).await??;
            if got != expected {
                let _ = std::fs::remove_file(&file);
                bail!("{}", t!("core.update.checksum_mismatch"));
            }
        }

        let (install, v, d) = (self.install.clone(), version.clone(), dir.clone());
        let (plan, stage) = tokio::task::spawn_blocking(move || stage(&install, &file, &d, &v))
            .await?
            .with_context(|| t!("core.update.extract_failed"))?;
        self.staged = Some(Staged { version: version.clone(), plan, stage });
        self.set(UpdateStatus::Ready { version }).await;
        Ok(())
    }

    /// Streams `asset` to `file`, resuming an earlier partial download.
    async fn fetch(&mut self, asset: &Asset, file: &Path, version: &str) -> Result<()> {
        let part = file.with_file_name(format!("{}.part", asset.name));
        let have = tokio::fs::metadata(&part).await.map(|m| m.len()).unwrap_or(0);
        let mut req = self.client.get(&asset.url);
        if have > 0 {
            req = req.header("Range", format!("bytes={have}-"));
        }
        let mut res = req.send().await?;
        if have > 0 && !res.status().is_success() {
            // e.g. 416 for a partial file that's already whole or too long: start over.
            let _ = tokio::fs::remove_file(&part).await;
            res = self.client.get(&asset.url).send().await?;
        }
        let mut res = res.error_for_status()?;
        let resumed = res.status() == reqwest::StatusCode::PARTIAL_CONTENT;
        let mut out = tokio::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .append(resumed)
            .truncate(!resumed)
            .open(&part)
            .await?;
        let mut done = if resumed { have } else { 0 };
        let total = res.content_length().map(|l| l + done).or(Some(asset.size).filter(|s| *s > 0));
        let mut last = std::time::Instant::now();
        while let Some(chunk) = res.chunk().await? {
            out.write_all(&chunk).await?;
            done += chunk.len() as u64;
            if last.elapsed() >= PROGRESS_EVERY {
                last = std::time::Instant::now();
                self.set(UpdateStatus::Downloading { version: version.to_string(), done, total }).await;
            }
        }
        out.flush().await?;
        drop(out);
        tokio::fs::rename(&part, file).await?;
        Ok(())
    }

    /// Writes the helper, which waits for process `pid` (YADM) to exit.
    fn write_helper(&mut self, pid: u32) -> Result<ApplyLaunch> {
        let staged = self.staged.as_ref().ok_or_else(|| anyhow!("no update is ready"))?;
        let updates = self.paths.updates_dir();
        let result = updates.join("result.json");
        let _ = std::fs::remove_file(&result);
        let script = helper_script(&staged.plan, pid, &staged.version, &staged.stage, &result);
        let windows = matches!(staged.plan, Plan::WinSetup { .. } | Plan::WinCopy { .. });
        let path = updates.join(if windows { "apply.ps1" } else { "apply.sh" });
        std::fs::create_dir_all(&updates)?;
        // PowerShell 5 reads a BOM-less script as the ANSI code page.
        let bytes = if windows { [b"\xEF\xBB\xBF".as_slice(), script.as_bytes()].concat() } else { script.into_bytes() };
        std::fs::write(&path, bytes)?;
        Ok(if windows {
            ApplyLaunch {
                program: "powershell.exe".into(),
                args: ["-NoProfile", "-ExecutionPolicy", "Bypass", "-WindowStyle", "Hidden", "-File"]
                    .into_iter()
                    .map(String::from)
                    .chain([path.to_string_lossy().into_owned()])
                    .collect(),
            }
        } else {
            ApplyLaunch { program: "/bin/sh".into(), args: vec![path.to_string_lossy().into_owned()] }
        })
    }
}

/// Unpacks the verified download `file` (in `dir`) for `install`. Blocking.
/// Returns what the helper should do and the folder it deletes afterwards.
fn stage(install: &InstallKind, file: &Path, dir: &Path, version: &str) -> Result<(Plan, PathBuf)> {
    let run = |cmd: &mut std::process::Command| -> Result<()> {
        yadm_aria2::no_window_std(cmd);
        let out = cmd.output()?;
        if !out.status.success() {
            bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(())
    };
    let fresh = |p: &Path| -> Result<()> {
        if p.exists() {
            std::fs::remove_dir_all(p)?;
        }
        std::fs::create_dir_all(p)?;
        Ok(())
    };
    match install {
        InstallKind::MacBundle { app } => {
            // Next to the bundle, so the swap is a rename on the same volume.
            let parent = app.parent().context("no parent folder")?;
            let stage = parent.join(format!(".YADM-update-{version}"));
            fresh(&stage)?;
            run(std::process::Command::new("ditto").arg("-x").arg("-k").arg(file).arg(&stage))?;
            let new = stage.join("YADM.app");
            if !new.join("Contents/MacOS/YADM").is_file() {
                bail!("the archive has no YADM.app");
            }
            let _ = run(std::process::Command::new("xattr").args(["-dr", "com.apple.quarantine"]).arg(&new));
            Ok((Plan::MacSwap { app: app.clone(), new }, stage))
        }
        InstallKind::LinuxDir { dir: target } => {
            let stage = dir.join("x");
            fresh(&stage)?;
            run(std::process::Command::new("tar").arg("-xzf").arg(file).arg("-C").arg(&stage))?;
            let new = stage.join("YADM-linux");
            if !new.join("yadm").is_file() {
                bail!("the archive has no yadm binary");
            }
            Ok((Plan::DirSwap { dir: target.clone(), new }, stage))
        }
        InstallKind::WinPortable { dir: target } => {
            let stage = dir.join("x");
            fresh(&stage)?;
            // bsdtar, part of Windows since 10 1803, reads zip files.
            run(std::process::Command::new("tar.exe").arg("-xf").arg(file).arg("-C").arg(&stage))?;
            let new = stage.join("YADM");
            if !new.join("YADM.exe").is_file() {
                bail!("the archive has no YADM.exe");
            }
            Ok((Plan::WinCopy { dir: target.clone(), new }, stage))
        }
        InstallKind::WinInstalled { dir: target } => {
            let plan = Plan::WinSetup { dir: target.clone(), setup: file.to_path_buf(), all_users: !writable(target) };
            Ok((plan, dir.to_path_buf()))
        }
        InstallKind::Unmanaged => bail!("{}", t!("core.update.unmanaged")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_versions() {
        assert_eq!(newer("0.8.0", "v0.9.0").map(|v| v.to_string()), Some("0.9.0".into()));
        assert!(newer("0.8.0", "v0.10.0").is_some(), "numeric, not lexical");
        assert!(newer("0.8.0", "0.8.1").is_some());
        assert!(newer("0.8.0", "v0.8.0").is_none());
        assert!(newer("0.8.0", "v0.7.9").is_none());
        assert!(newer("0.8.0", "v0.9.0-rc.1").is_none());
        assert!(newer("0.8.0", "garbage").is_none());
    }

    #[test]
    fn parses_github_release() {
        let json = r#"{"tag_name":"v0.9.0","html_url":"https://github.com/amovah/yadm/releases/tag/v0.9.0",
            "draft":false,"prerelease":false,"body":"notes",
            "assets":[{"name":"YADM-0.9.0-linux-x64.tar.gz","browser_download_url":"https://x/a.tgz","size":42,"id":1},
                      {"name":"SHA256SUMS","browser_download_url":"https://x/sums","size":300}]}"#;
        let r = parse_release(json).unwrap();
        assert_eq!(r.tag_name, "v0.9.0");
        assert_eq!(
            r.asset("YADM-0.9.0-linux-x64.tar.gz"),
            Some(Asset { name: "YADM-0.9.0-linux-x64.tar.gz".into(), url: "https://x/a.tgz".into(), size: 42 })
        );
        assert!(r.asset(SUMS_NAME).is_some());
        assert!(r.asset("nope").is_none());
        assert!(parse_release("{}").is_err());
    }

    #[test]
    fn picks_the_asset_for_this_install() {
        let p = PathBuf::from("/x");
        let mac = InstallKind::MacBundle { app: p.clone() };
        let linux = InstallKind::LinuxDir { dir: p.clone() };
        let win = InstallKind::WinInstalled { dir: p.clone() };
        let portable = InstallKind::WinPortable { dir: p.clone() };
        assert_eq!(asset_name("1.0.0", "aarch64", &mac).as_deref(), Some("YADM-1.0.0-macos-arm64.zip"));
        assert_eq!(asset_name("1.0.0", "x86_64", &mac).as_deref(), Some("YADM-1.0.0-macos-x64.zip"));
        assert_eq!(asset_name("1.0.0", "x86_64", &linux).as_deref(), Some("YADM-1.0.0-linux-x64.tar.gz"));
        assert_eq!(asset_name("1.0.0", "aarch64", &linux), None);
        assert_eq!(asset_name("1.0.0", "x86_64", &win).as_deref(), Some("YADM-1.0.0-windows-x64-setup.exe"));
        assert_eq!(asset_name("1.0.0", "x86_64", &portable).as_deref(), Some("YADM-1.0.0-windows-x64.zip"));
        assert_eq!(asset_name("1.0.0", "aarch64", &win), None);
        assert_eq!(asset_name("1.0.0", "x86_64", &InstallKind::Unmanaged), None);
        assert_eq!(asset_name("1.0.0", "riscv64", &mac), None);
    }

    #[test]
    fn reads_checksums() {
        let a = "a".repeat(64);
        let b = format!("0123456789abcdef{}", "0".repeat(48));
        let text = format!(
            "{a}  YADM-1.0.0-windows-x64.zip\r\n{b} *YADM-1.0.0-windows-x64-setup.exe\r\nzz  broken\n{}  short\n",
            "1".repeat(10)
        );
        assert_eq!(parse_sums(&text, "YADM-1.0.0-windows-x64.zip"), Some([0xaa; 32]));
        let setup = parse_sums(&text, "YADM-1.0.0-windows-x64-setup.exe").unwrap();
        assert_eq!(&setup[..8], &[0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef]);
        assert_eq!(parse_sums(&text, "YADM-1.0.0-windows-x64"), None);
        assert_eq!(parse_sums(&text, "missing"), None);
        assert_eq!(parse_sums(&text, "broken"), None);
        assert_eq!(parse_sums(&text, "short"), None);
    }

    #[test]
    fn hashes_files() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("f");
        std::fs::write(&p, b"abc").unwrap();
        let sum = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(sha256_file(&p).unwrap(), decode_hash(sum).unwrap());
    }

    #[test]
    fn detects_installs() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        // An unpacked release archive.
        std::fs::create_dir_all(root.join("extension")).unwrap();
        std::fs::write(root.join("extension/manifest.json"), "{}").unwrap();
        std::fs::create_dir_all(root.join("licenses")).unwrap();
        let exe = root.join("yadm");
        assert_eq!(detect_install(&exe, "linux"), InstallKind::LinuxDir { dir: root.to_path_buf() });
        assert_eq!(detect_install(&exe, "windows"), InstallKind::WinPortable { dir: root.to_path_buf() });
        std::fs::write(root.join("unins000.exe"), "").unwrap();
        assert_eq!(detect_install(&exe, "windows"), InstallKind::WinInstalled { dir: root.to_path_buf() });
        // A dev build.
        assert_eq!(detect_install(&root.join("target/release/yadm"), "linux"), InstallKind::Unmanaged);

        let app = PathBuf::from("/Applications/YADM.app");
        assert_eq!(detect_install(&app.join("Contents/MacOS/YADM"), "macos"), InstallKind::MacBundle { app: app.clone() });
        assert_eq!(detect_install(Path::new("/Users/me/yadm/target/release/yadm"), "macos"), InstallKind::Unmanaged);
        let translocated = Path::new("/private/var/folders/x/AppTranslocation/ABC/d/YADM.app/Contents/MacOS/YADM");
        assert_eq!(detect_install(translocated, "macos"), InstallKind::Unmanaged);
        assert_eq!(detect_install(&exe, "freebsd"), InstallKind::Unmanaged);
    }

    #[test]
    fn quotes_paths_in_scripts() {
        let plan = Plan::MacSwap { app: "/Users/o'neil/My Apps/YADM.app".into(), new: "/Users/o'neil/My Apps/.YADM-update-1.0.0/YADM.app".into() };
        let s = helper_script(&plan, 4242, "1.0.0", Path::new("/stage"), Path::new("/r.json"));
        assert!(s.contains("APP_PID=4242\n"), "{s}");
        assert!(s.contains(r"TARGET='/Users/o'\''neil/My Apps/YADM.app'"), "{s}");
        assert!(s.contains(r#"open "$TARGET""#), "{s}");

        let plan = Plan::DirSwap { dir: "/opt/y adm".into(), new: "/d/x/YADM-linux".into() };
        let s = helper_script(&plan, 7, "1.0.0", Path::new("/d/x"), Path::new("/r.json"));
        assert!(s.contains("TARGET='/opt/y adm'"), "{s}");
        assert!(s.contains(r#"setsid "$TARGET/yadm""#), "{s}");

        let plan = Plan::WinSetup { dir: r"C:\Users\o'neil\YADM".into(), setup: r"C:\d\setup.exe".into(), all_users: true };
        let s = helper_script(&plan, 9, "1.0.0", Path::new(r"C:\d"), Path::new(r"C:\r.json"));
        assert!(s.contains(r"$Dir = 'C:\Users\o''neil\YADM'"), "{s}");
        assert!(s.contains("/ALLUSERS"), "{s}");
        assert!(s.contains("$AppPid = 9"), "{s}");
    }

    #[test]
    fn sh_scripts_are_valid() {
        let plans = [
            Plan::MacSwap { app: "/a/YADM.app".into(), new: "/a/.s/YADM.app".into() },
            Plan::DirSwap { dir: "/a/b".into(), new: "/c/YADM-linux".into() },
        ];
        for plan in plans {
            let s = helper_script(&plan, 1, "1.0.0", Path::new("/s"), Path::new("/r"));
            let ok = std::process::Command::new("sh").arg("-n").arg("-c").arg(&s).status();
            if let Ok(st) = ok {
                assert!(st.success(), "{s}");
            }
        }
    }

    #[test]
    fn dir_swap_replaces_files_and_relaunches() {
        if cfg!(windows) {
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("app");
        let new = tmp.path().join("stage/YADM-linux");
        std::fs::create_dir_all(target.join("extension")).unwrap();
        std::fs::write(target.join("extension/old.js"), "old").unwrap();
        std::fs::write(target.join("keep.txt"), "user file").unwrap();
        std::fs::create_dir_all(new.join("extension")).unwrap();
        std::fs::write(new.join("extension/new.js"), "new").unwrap();
        // The relaunched "binary" records that it ran.
        let marker = tmp.path().join("launched");
        std::fs::write(new.join("yadm"), format!("#!/bin/sh\ntouch {}\n", sh_quote(&marker))).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(new.join("yadm"), std::fs::Permissions::from_mode(0o755)).unwrap();

        let result = tmp.path().join("result.json");
        let plan = Plan::DirSwap { dir: target.clone(), new };
        // A pid that isn't running: the helper doesn't wait.
        let script = helper_script(&plan, 999_999, "1.0.0", &tmp.path().join("stage"), &result);
        // Run from a file, like the app does: with `sh -c` the script text
        // (target path included) would be in the shell's own command line.
        let file = tmp.path().join("apply.sh");
        std::fs::write(&file, script).unwrap();
        let st = std::process::Command::new("sh").arg(&file).status().unwrap();
        assert!(st.success());
        assert!(target.join("extension/new.js").is_file());
        assert!(!target.join("extension/old.js").exists());
        assert_eq!(std::fs::read_to_string(target.join("keep.txt")).unwrap(), "user file");
        assert!(!target.join(".old-1.0.0").exists());
        assert!(!tmp.path().join("stage").exists());
        let r = take_result(&result).unwrap();
        assert!(r.ok, "{r:?}");
        assert_eq!(r.version, "1.0.0");
        for _ in 0..50 {
            if marker.exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(marker.exists(), "relaunched");
    }

    #[test]
    fn reads_results_with_bom() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("result.json");
        std::fs::write(&p, "\u{feff}{\"ok\":false,\"version\":\"1.0.0\",\"detail\":\"denied\"}\r\n").unwrap();
        assert_eq!(take_result(&p), Some(ApplyResult { ok: false, version: "1.0.0".into(), detail: "denied".into() }));
        assert!(!p.exists());
        assert_eq!(take_result(&p), None);
    }

    #[test]
    fn state_roundtrips() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("update.json");
        assert_eq!(UpdateState::load(&p), UpdateState::default());
        let s = UpdateState { last_check: 5, etag: Some("\"x\"".into()), skipped: Some("1.0.0".into()), ..Default::default() };
        s.save(&p).unwrap();
        assert_eq!(UpdateState::load(&p), s);
    }
    /// Serves `routes` (path → body) over HTTP/1.1, one response per connection.
    async fn serve(routes: std::collections::HashMap<String, Vec<u8>>) -> String {
        use tokio::io::AsyncReadExt;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let routes = std::sync::Arc::new(routes);
        tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = listener.accept().await else { return };
                let routes = routes.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 8192];
                    let mut n = 0;
                    while !buf[..n].windows(4).any(|w| w == b"\r\n\r\n") {
                        match s.read(&mut buf[n..]).await {
                            Ok(0) | Err(_) => return,
                            Ok(k) => n += k,
                        }
                    }
                    let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                    let path = req.split_whitespace().nth(1).unwrap_or("/").to_string();
                    let (status, body) = match routes.get(&path) {
                        Some(b) => ("200 OK", b.clone()),
                        None => ("404 Not Found", vec![]),
                    };
                    let head = format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                    let _ = s.write_all(head.as_bytes()).await;
                    let _ = s.write_all(&body).await;
                    let _ = s.shutdown().await;
                });
            }
        });
        base
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// Check → download → verify → unpack → helper → installed and relaunched,
    /// for an unpacked Linux tarball (runs on any Unix with `tar`).
    #[cfg(unix)]
    #[tokio::test]
    async fn updates_end_to_end() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        // The new release's archive.
        let src = root.join("src/YADM-linux");
        std::fs::create_dir_all(src.join("extension")).unwrap();
        std::fs::write(src.join("extension/new.js"), "new").unwrap();
        let marker = root.join("launched");
        std::fs::write(src.join("yadm"), format!("#!/bin/sh\ntouch {}\n", sh_quote(&marker))).unwrap();
        std::fs::set_permissions(src.join("yadm"), std::fs::Permissions::from_mode(0o755)).unwrap();
        let tgz = root.join("pkg.tgz");
        let st = std::process::Command::new("tar").arg("-czf").arg(&tgz).arg("-C").arg(root.join("src")).arg("YADM-linux").status().unwrap();
        assert!(st.success());
        let archive = std::fs::read(&tgz).unwrap();
        // The installed copy.
        let target = root.join("app");
        std::fs::create_dir_all(target.join("extension")).unwrap();
        std::fs::write(target.join("extension/old.js"), "old").unwrap();

        let name = "YADM-99.0.0-linux-x64.tar.gz";
        let mut routes = std::collections::HashMap::new();
        routes.insert("/asset".to_string(), archive.clone());
        routes.insert("/sums".to_string(), format!("{}  {name}\n", hex(&Sha256::digest(&archive))).into_bytes());
        // The release JSON points at the server that has the files.
        let base = serve(routes.clone()).await;
        let json = format!(
            r#"{{"tag_name":"v99.0.0","html_url":"{base}/page","draft":false,"prerelease":false,
               "assets":[{{"name":"{name}","browser_download_url":"{base}/asset","size":{}}},
                         {{"name":"SHA256SUMS","browser_download_url":"{base}/sums","size":1}}]}}"#,
            archive.len()
        );
        routes.insert("/latest".to_string(), json.into_bytes());
        let base = serve(routes).await;

        let (ev_tx, ev_rx) = async_channel::unbounded();
        let mut u = Updater {
            paths: Paths::at(root.join("data")),
            state: UpdateState::default(),
            status: UpdateStatus::Idle,
            enabled: true,
            client: http_client(&Settings { proxy: String::new(), ..Settings::default() }),
            install: InstallKind::LinuxDir { dir: target.clone() },
            arch: "x86_64",
            latest_url: format!("{base}/latest"),
            ev: ev_tx,
            staged: None,
        };

        u.check(false).await;
        let UpdateStatus::Available { release, manual_only, announce } = u.status.clone() else { panic!("{:?}", u.status) };
        assert_eq!(release.version, "99.0.0");
        assert_eq!(manual_only, None);
        assert!(announce);
        // Announced once.
        u.check(false).await;
        assert!(matches!(u.status, UpdateStatus::Available { announce: false, .. }), "{:?}", u.status);

        u.handle(UpdateCommand::Download).await;
        assert_eq!(u.status, UpdateStatus::Ready { version: "99.0.0".into() });
        assert!(std::iter::from_fn(|| ev_rx.try_recv().ok()).any(|e| matches!(e, Event::AppUpdate(UpdateStatus::Ready { .. }))));

        // A pid that isn't running: the helper doesn't wait.
        let launch = u.write_helper(999_999).unwrap();
        let st = std::process::Command::new(&launch.program).args(&launch.args).status().unwrap();
        assert!(st.success());
        assert!(target.join("extension/new.js").is_file());
        assert!(!target.join("extension/old.js").exists());
        let r = take_result(&u.paths.updates_dir().join("result.json")).unwrap();
        assert!(r.ok, "{r:?}");
        for _ in 0..50 {
            if marker.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(marker.exists(), "relaunched");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn refuses_a_damaged_download() {
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("app");
        std::fs::create_dir_all(&target).unwrap();
        let name = "YADM-99.0.0-linux-x64.tar.gz";
        let mut routes = std::collections::HashMap::new();
        routes.insert("/asset".to_string(), b"not the real archive".to_vec());
        routes.insert("/sums".to_string(), format!("{}  {name}\n", "0".repeat(64)).into_bytes());
        let base = serve(routes.clone()).await;
        routes.insert(
            "/latest".to_string(),
            format!(
                r#"{{"tag_name":"v99.0.0","html_url":"{base}/page","assets":[{{"name":"{name}","browser_download_url":"{base}/asset","size":20}},{{"name":"SHA256SUMS","browser_download_url":"{base}/sums","size":1}}]}}"#
            )
            .into_bytes(),
        );
        let base = serve(routes).await;
        let (ev_tx, _ev_rx) = async_channel::unbounded();
        let mut u = Updater {
            paths: Paths::at(tmp.path().join("data")),
            state: UpdateState::default(),
            status: UpdateStatus::Idle,
            enabled: true,
            client: http_client(&Settings::default()),
            install: InstallKind::LinuxDir { dir: target },
            arch: "x86_64",
            latest_url: format!("{base}/latest"),
            ev: ev_tx,
            staged: None,
        };
        u.check(true).await;
        u.handle(UpdateCommand::Download).await;
        let UpdateStatus::Error { message, release } = &u.status else { panic!("{:?}", u.status) };
        assert!(message.contains("checksum"), "{message}");
        assert!(release.is_some(), "can retry");
        assert!(u.staged.is_none());
    }
    /// Without `SHA256SUMS` (releases before 0.9) the update is offered, but only
    /// through the release page.
    #[tokio::test]
    async fn needs_checksums_to_install() {
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("app");
        std::fs::create_dir_all(&target).unwrap();
        let mut routes = std::collections::HashMap::new();
        routes.insert(
            "/latest".to_string(),
            br#"{"tag_name":"v99.0.0","html_url":"https://example.com/page","assets":[{"name":"YADM-99.0.0-linux-x64.tar.gz","browser_download_url":"https://example.com/a","size":1}]}"#.to_vec(),
        );
        let base = serve(routes).await;
        let (ev_tx, _ev_rx) = async_channel::unbounded();
        let mut u = Updater {
            paths: Paths::at(tmp.path().join("data")),
            state: UpdateState::default(),
            status: UpdateStatus::Idle,
            enabled: true,
            client: http_client(&Settings::default()),
            install: InstallKind::LinuxDir { dir: target },
            arch: "x86_64",
            latest_url: format!("{base}/latest"),
            ev: ev_tx,
            staged: None,
        };
        u.check(true).await;
        let UpdateStatus::Available { manual_only, release, .. } = &u.status else { panic!("{:?}", u.status) };
        assert!(manual_only.is_some());
        assert_eq!(release.notes_url, "https://example.com/page");
    }
    /// A throwaway `YADM.app` whose executable records that it ran.
    #[cfg(target_os = "macos")]
    fn fake_bundle(app: &Path, marker: &Path, tag: &str) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
        std::fs::write(
            app.join("Contents/Info.plist"),
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleIdentifier</key><string>dev.yadm.selfupdate-test.{tag}</string>
  <key>CFBundleExecutable</key><string>YADM</string>
  <key>CFBundlePackageType</key><string>APPL</string>
</dict></plist>"#
            ),
        )
        .unwrap();
        let exe = app.join("Contents/MacOS/YADM");
        std::fs::write(&exe, format!("#!/bin/sh\necho {tag} > {}\n", sh_quote(marker))).unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// The macOS path for real: ditto, quarantine, the bundle swap and `open`.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn updates_a_mac_bundle_end_to_end() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let marker = root.join("launched");
        let app = root.join("Apps/YADM.app");
        fake_bundle(&app, &marker, "old");
        // The release's zip, made like release.yml does.
        let new = root.join("build/YADM.app");
        fake_bundle(&new, &marker, "new");
        let zip = root.join("pkg.zip");
        let st = std::process::Command::new("ditto").args(["-c", "-k", "--keepParent"]).arg(&new).arg(&zip).status().unwrap();
        assert!(st.success());
        let archive = std::fs::read(&zip).unwrap();

        let name = "YADM-99.0.0-macos-arm64.zip";
        let mut routes = std::collections::HashMap::new();
        routes.insert("/asset".to_string(), archive.clone());
        routes.insert("/sums".to_string(), format!("{} *{name}\n", hex(&Sha256::digest(&archive))).into_bytes());
        let files = serve(routes.clone()).await;
        routes.insert(
            "/latest".to_string(),
            format!(
                r#"{{"tag_name":"v99.0.0","html_url":"{files}/page","assets":[{{"name":"{name}","browser_download_url":"{files}/asset","size":{}}},{{"name":"SHA256SUMS","browser_download_url":"{files}/sums","size":1}}]}}"#,
                archive.len()
            )
            .into_bytes(),
        );
        let base = serve(routes).await;

        let (ev_tx, _ev_rx) = async_channel::unbounded();
        let mut u = Updater {
            paths: Paths::at(root.join("data")),
            state: UpdateState::default(),
            status: UpdateStatus::Idle,
            enabled: true,
            client: http_client(&Settings::default()),
            install: detect_install(&app.join("Contents/MacOS/YADM"), "macos"),
            arch: "aarch64",
            latest_url: format!("{base}/latest"),
            ev: ev_tx,
            staged: None,
        };
        assert_eq!(u.install, InstallKind::MacBundle { app: app.clone() });
        u.check(true).await;
        assert!(matches!(u.status, UpdateStatus::Available { manual_only: None, .. }), "{:?}", u.status);
        u.handle(UpdateCommand::Download).await;
        assert_eq!(u.status, UpdateStatus::Ready { version: "99.0.0".into() });
        // Staged next to the bundle, for a same-volume rename.
        assert!(root.join("Apps/.YADM-update-99.0.0/YADM.app/Contents/MacOS/YADM").is_file());

        let launch = u.write_helper(999_999).unwrap();
        let st = std::process::Command::new(&launch.program).args(&launch.args).status().unwrap();
        assert!(st.success());
        let r = take_result(&u.paths.updates_dir().join("result.json")).unwrap();
        assert!(r.ok, "{r:?}");
        assert!(!root.join("Apps/YADM.app.old").exists());
        assert!(!root.join("Apps/.YADM-update-99.0.0").exists());
        let exe = std::fs::read_to_string(app.join("Contents/MacOS/YADM")).unwrap();
        assert!(exe.contains("echo new"), "{exe}");
        // `open` started the new bundle.
        for _ in 0..100 {
            if std::fs::read_to_string(&marker).is_ok_and(|s| s.trim() == "new") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(std::fs::read_to_string(&marker).unwrap_or_default().trim(), "new");
    }

    /// Talks to the real GitHub API (TLS, headers, JSON). `cargo test -- --ignored`.
    #[tokio::test]
    #[ignore = "network"]
    async fn checks_github_for_real() {
        let tmp = tempfile::tempdir().unwrap();
        let (ev_tx, _ev_rx) = async_channel::unbounded();
        let mut u = Updater {
            paths: Paths::at(tmp.path()),
            state: UpdateState::default(),
            status: UpdateStatus::Idle,
            enabled: true,
            client: http_client(&Settings::default()),
            install: InstallKind::Unmanaged,
            arch: std::env::consts::ARCH,
            latest_url: LATEST_URL.into(),
            ev: ev_tx,
            staged: None,
        };
        let gh = u.fetch_latest().await.unwrap();
        assert!(gh.tag_name.starts_with('v'), "{gh:?}");
        assert!(u.state.etag.is_some());
        // The ETag makes the second request a cheap 304.
        assert_eq!(u.fetch_latest().await.unwrap(), gh);
        u.check(true).await;
        assert!(matches!(u.status, UpdateStatus::UpToDate { .. } | UpdateStatus::Available { .. }), "{:?}", u.status);
    }
}
