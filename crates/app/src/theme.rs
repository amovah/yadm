//! Workbench theme for gpui-component, loaded from `themes/workbench.json`.

use gpui_kit::component::notification::NotificationSettings;
use gpui_kit::component::{Theme, ThemeMode, ThemeRegistry};
use gpui_kit::{Anchor, App, Hsla, WindowAppearance, px, rgb};
use yadm_core::ThemePref;

const WORKBENCH: &str = include_str!("../../../themes/workbench.json");

pub fn init(pref: ThemePref, cx: &mut App) {
    if let Err(e) = ThemeRegistry::global_mut(cx).load_themes_from_str(WORKBENCH) {
        tracing::error!("failed to load Workbench theme: {e:#}");
        return;
    }
    let themes = ThemeRegistry::global(cx).themes().clone();
    let light = themes.get("Workbench Light").cloned();
    let dark = themes.get("Workbench Dark").cloned();
    Theme::update(cx, |theme| {
        if let Some(l) = light {
            theme.light_theme = l;
        }
        if let Some(d) = dark {
            theme.dark_theme = d;
        }
    });
    apply(pref, cx);
}

pub fn apply(pref: ThemePref, cx: &mut App) {
    let mode = match pref {
        ThemePref::Light => ThemeMode::Light,
        ThemePref::Dark => ThemeMode::Dark,
        ThemePref::System => match cx.window_appearance() {
            WindowAppearance::Dark | WindowAppearance::VibrantDark => ThemeMode::Dark,
            _ => ThemeMode::Light,
        },
    };
    Theme::change(mode, None, cx);
    // Changing mode reloads the theme file, so the scaled sizes are reapplied
    // from fixed bases every time. gpui-component sizes its controls in rems
    // derived from `font_size`, so this scales them along with the text.
    let scale = crate::ui::kit::ui_scale();
    let theme = Theme::global_mut(cx);
    theme.font_size = px(15. * scale);
    theme.mono_font_size = px(13. * scale);
    // Persian and Arabic need Plex Sans Arabic, which also covers Latin text.
    theme.font_family = crate::fonts::sans().into();
    theme.mono_font_family = crate::fonts::MONO.into();
    // Toasts stack up from the bottom corner away from the sidebar (left in
    // right-to-left languages), clear of the toolbar and the detail panel's
    // actions, with room below for the "Clear all" pill.
    theme.notification.placement = if crate::ui::kit::rtl() { Anchor::BottomLeft } else { Anchor::BottomRight };
    theme.notification.margins.bottom = NotificationSettings::default().margins.bottom + px(crate::ui::root::CLEAR_PILL_ROOM * scale);
    cx.refresh_windows();
}

/// Workbench colors beyond the gpui-component theme: status colors for
/// dots, bars and the piece map, plus the soft fills behind them.
pub struct Palette {
    pub accent: Hsla,
    /// Accent for text on light surfaces (percentages, links).
    pub accent_ink: Hsla,
    /// Background of the selected row.
    pub accent_soft: Hsla,
    /// Pieces being downloaded right now.
    pub accent_light: Hsla,
    pub green: Hsla,
    pub yellow: Hsla,
    /// The limit line and other warnings written as text.
    pub yellow_ink: Hsla,
    pub red: Hsla,
    /// Empty part of progress bars and missing pieces.
    pub track: Hsla,
    /// Stat tiles and other quiet panels.
    pub tile: Hsla,
}

pub fn palette(cx: &App) -> Palette {
    let dark = Theme::global(cx).is_dark();
    let c = |d: u32, l: u32| -> Hsla { rgb(if dark { d } else { l }).into() };
    Palette {
        accent: c(0xF97316, 0xEA580C),
        accent_ink: c(0xFDBA74, 0xC2410C),
        accent_soft: c(0x2A1A0E, 0xFFF7ED),
        accent_light: c(0x9A4A16, 0xFDBA74),
        green: c(0x22C55E, 0x16A34A),
        yellow: c(0xEAB308, 0xCA8A04),
        yellow_ink: c(0xFACC15, 0xB45309),
        red: c(0xEF4444, 0xDC2626),
        track: c(0x262626, 0xEFEFED),
        tile: c(0x212121, 0xF7F7F5),
    }
}
