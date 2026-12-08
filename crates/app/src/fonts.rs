//! IBM Plex, bundled so the interface looks the same on every platform.
//! Plex Sans Arabic covers Persian and Arabic (and has Latin glyphs too);
//! Plex Mono keeps speeds, sizes and percentages from jumping as they change.

use gpui_kit::App;
use std::borrow::Cow;

/// Interface text.
pub const SANS: &str = "IBM Plex Sans";
/// Interface text in right-to-left languages.
pub const SANS_ARABIC: &str = "IBM Plex Sans Arabic";
/// Numbers: speeds, sizes, percentages, counts.
pub const MONO: &str = "IBM Plex Mono";

macro_rules! font {
    ($file:literal) => {
        Cow::Borrowed(include_bytes!(concat!("../assets/fonts/", $file)).as_slice())
    };
}

pub fn load(cx: &mut App) {
    let fonts = vec![
        font!("IBMPlexSans-Regular.ttf"),
        font!("IBMPlexSans-Medium.ttf"),
        font!("IBMPlexSans-SemiBold.ttf"),
        font!("IBMPlexSans-Bold.ttf"),
        font!("IBMPlexMono-Medium.ttf"),
        font!("IBMPlexMono-SemiBold.ttf"),
        font!("IBMPlexSansArabic-Regular.ttf"),
        font!("IBMPlexSansArabic-Medium.ttf"),
        font!("IBMPlexSansArabic-SemiBold.ttf"),
        font!("IBMPlexSansArabic-Bold.ttf"),
    ];
    if let Err(e) = cx.text_system().add_fonts(fonts) {
        tracing::error!("failed to load bundled fonts: {e:#}");
    }
}

/// The interface font for the current language.
pub fn sans() -> &'static str {
    if yadm_core::i18n::is_rtl() { SANS_ARABIC } else { SANS }
}
