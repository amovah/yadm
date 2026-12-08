//! YADM core: everything below the UI.
//!
//! The UI talks to [`Engine`] through [`EngineHandle`]: it sends [`Command`]s
//! and receives [`Event`]s (snapshots, toasts, details). All async work runs
//! on a dedicated tokio runtime thread owned by the engine.

pub mod category;
mod engine;
pub mod format;
pub mod i18n;
pub mod model;
pub mod paths;
pub mod schedule;
pub mod selfupdate;
pub mod settings;
pub mod store;
pub mod torrent;
pub mod video;

pub use category::Category;
pub use engine::{Engine, EngineHandle, name_from_uri};
pub use model::*;
pub use paths::Paths;
pub use settings::{BridgeSettings, BrowserAction, Settings, ThemePref, VideoSettings};
pub use yadm_bridge::BrowserRequest;

rust_i18n::i18n!("../../locales", fallback = "en");
