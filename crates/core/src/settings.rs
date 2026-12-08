use crate::category::Category;
use crate::schedule::ScheduleRule;
use anyhow::Result;
use rand::Rng;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
pub use yadm_bridge::BrowserAction;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ThemePref {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BridgeSettings {
    pub enabled: bool,
    pub port: u16,
    pub token: String,
    /// What to do with a download the browser hands over.
    pub on_download: BrowserAction,
    /// Old on/off form of `on_download = "now"`; read once, never written.
    #[serde(skip_serializing)]
    pub auto_start: bool,
}

impl Default for BridgeSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            port: 17863,
            token: new_token(),
            on_download: BrowserAction::Ask,
            auto_start: false,
        }
    }
}

/// Video downloads through yt-dlp.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VideoSettings {
    /// Overrides for the tool locations; `None` finds them automatically.
    pub ytdlp_path: Option<PathBuf>,
    pub ffmpeg_path: Option<PathBuf>,
    pub deno_path: Option<PathBuf>,
    /// Preselected quality: "best", "audio" or a maximum height like "1080".
    pub default_quality: String,
    /// Browser to read cookies from (signed-in or age-restricted videos).
    pub cookies_from_browser: Option<String>,
    /// Video downloads running at the same time.
    pub max_concurrent: u32,
}

impl Default for VideoSettings {
    fn default() -> Self {
        Self {
            ytdlp_path: None,
            ffmpeg_path: None,
            deno_path: None,
            default_quality: "1080".into(),
            cookies_from_browser: None,
            max_concurrent: 2,
        }
    }
}

pub fn new_token() -> String {
    rand::rng()
        .sample_iter(&rand::distr::Alphanumeric)
        .take(24)
        .map(char::from)
        .collect()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub download_dir: PathBuf,
    /// Put new downloads into `<dir>/<Category>/`.
    pub category_folders: bool,
    /// Folders chosen for single categories; they win over the two above.
    pub category_dirs: BTreeMap<Category, PathBuf>,
    pub max_concurrent: u32,
    pub split: u32,
    pub max_connections_per_server: u32,
    /// Bytes/s, 0 = unlimited.
    pub max_download_limit: u64,
    pub max_upload_limit: u64,
    pub user_agent: String,
    pub proxy: String,
    pub seed_ratio: f32,
    pub bridge: BridgeSettings,
    pub video: VideoSettings,
    pub clipboard_monitor: bool,
    pub close_to_tray: bool,
    pub show_tray: bool,
    pub notify_on_complete: bool,
    /// Notify when a download is added (from the app or the browser).
    pub notify_on_add: bool,
    /// Notify when a download starts transferring.
    pub notify_on_start: bool,
    /// Start YADM in the background when the user logs in (off by default).
    pub launch_at_login: bool,
    /// Look for new YADM releases once a day.
    pub check_for_updates: bool,
    pub theme: ThemePref,
    /// Interface size multiplier; `None` follows the system (GNOME's text
    /// scaling on Linux, 1.0 elsewhere since macOS/Windows scale natively).
    pub ui_scale: Option<f32>,
    /// UI language as a locale tag from `i18n::LANGUAGES`; `None` follows the system.
    pub language: Option<String>,
    pub schedule: Vec<ScheduleRule>,
    /// Raw aria2 options applied globally (advanced).
    pub aria2_options: BTreeMap<String, String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            download_dir: dirs::download_dir().unwrap_or_else(|| PathBuf::from(".")),
            category_folders: true,
            category_dirs: BTreeMap::new(),
            max_concurrent: 1,
            split: 8,
            max_connections_per_server: 8,
            max_download_limit: 0,
            max_upload_limit: 0,
            user_agent: String::new(),
            proxy: String::new(),
            seed_ratio: 1.0,
            bridge: BridgeSettings::default(),
            video: VideoSettings::default(),
            clipboard_monitor: false,
            close_to_tray: true,
            show_tray: true,
            notify_on_complete: true,
            notify_on_add: true,
            notify_on_start: true,
            launch_at_login: false,
            check_for_updates: true,
            theme: ThemePref::System,
            ui_scale: None,
            language: None,
            schedule: vec![],
            aria2_options: BTreeMap::new(),
        }
    }
}

impl Settings {
    pub fn load(path: &Path) -> Self {
        let loaded = std::fs::read_to_string(path)
            .ok()
            .and_then(|s| match toml::from_str::<Settings>(&s) {
                Ok(v) => Some(v),
                Err(e) => {
                    tracing::warn!("invalid settings, using defaults: {e}");
                    None
                }
            });
        match loaded {
            Some(mut s) => {
                if std::mem::take(&mut s.bridge.auto_start) {
                    s.bridge.on_download = BrowserAction::Now;
                }
                s
            }
            None => {
                let s = Settings::default();
                let _ = s.save(path);
                s
            }
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, toml::to_string_pretty(self)?)?;
        std::fs::rename(tmp, path)?;
        Ok(())
    }

    /// Where a new download of `category` goes unless the user picks a folder.
    pub fn dir_for(&self, category: Category) -> PathBuf {
        if let Some(dir) = self.category_dirs.get(&category) {
            return dir.clone();
        }
        if self.category_folders {
            self.download_dir.join(category.folder())
        } else {
            self.download_dir.clone()
        }
    }

    /// Global aria2 options derived from these settings (without limits, which the scheduler owns).
    pub fn aria2_global_options(&self) -> BTreeMap<String, String> {
        let mut o = BTreeMap::new();
        o.insert("dir".into(), self.download_dir.display().to_string());
        o.insert(
            "max-concurrent-downloads".into(),
            self.max_concurrent.max(1).to_string(),
        );
        o.insert("split".into(), self.split.clamp(1, 64).to_string());
        o.insert(
            "max-connection-per-server".into(),
            self.max_connections_per_server.clamp(1, 16).to_string(),
        );
        o.insert("seed-ratio".into(), format!("{:.2}", self.seed_ratio));
        if !self.user_agent.is_empty() {
            o.insert("user-agent".into(), self.user_agent.clone());
        }
        o.insert("all-proxy".into(), self.proxy.clone());
        for (k, v) in &self.aria2_options {
            o.insert(k.clone(), v.clone());
        }
        o
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("settings.toml");
        let s = Settings::load(&p);
        assert!(p.exists());
        assert_eq!(s.bridge.token.len(), 24);
        let mut s2 = s.clone();
        s2.max_concurrent = 3;
        s2.save(&p).unwrap();
        assert_eq!(Settings::load(&p), s2);
        // Unknown/missing fields fall back to defaults.
        std::fs::write(&p, "max_concurrent = 9\n").unwrap();
        let s3 = Settings::load(&p);
        assert_eq!(s3.max_concurrent, 9);
        assert_eq!(s3.split, 8);
        assert!(s3.check_for_updates);
    }

    #[test]
    fn old_auto_start_becomes_download_now() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("settings.toml");
        std::fs::write(&p, "[bridge]\nauto_start = true\n").unwrap();
        let s = Settings::load(&p);
        assert_eq!(s.bridge.on_download, BrowserAction::Now);
        s.save(&p).unwrap();
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(!text.contains("auto_start"), "{text}");
        assert!(text.contains("on_download = \"now\""), "{text}");
        std::fs::write(&p, "[bridge]\nauto_start = false\n").unwrap();
        assert_eq!(Settings::load(&p).bridge.on_download, BrowserAction::Ask);
    }

    #[test]
    fn category_dirs_roundtrip_and_resolve() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("settings.toml");
        let mut s = Settings { download_dir: "/dl".into(), ..Settings::default() };
        s.category_dirs.insert(Category::Archives, "/zips".into());
        s.save(&p).unwrap();
        let back = Settings::load(&p);
        assert_eq!(back.category_dirs, s.category_dirs);
        assert_eq!(back.dir_for(Category::Archives), PathBuf::from("/zips"));
        assert_eq!(back.dir_for(Category::Video), PathBuf::from("/dl/Video"));
        let flat = Settings { category_folders: false, ..back };
        assert_eq!(flat.dir_for(Category::Video), PathBuf::from("/dl"));
        assert_eq!(flat.dir_for(Category::Archives), PathBuf::from("/zips"));
    }
}
