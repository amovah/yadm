//! Per-OS differences: shortcut modifiers and labels, file manager naming,
//! bundled resource locations.

use rust_i18n::t;
use std::path::{Path, PathBuf};

pub const IS_MAC: bool = cfg!(target_os = "macos");

/// Whether YADM has a menu bar / system tray icon. On Linux it needs a
/// StatusNotifierItem host (GNOME: the AppIndicator extension); without one,
/// [`crate::tray`] reports inactive and closing the window quits as usual.
pub const HAS_TRAY: bool = cfg!(any(target_os = "macos", windows, target_os = "linux"));

/// Whether YADM can register itself to start at login (see [`crate::autostart`]).
pub const HAS_AUTOSTART: bool = cfg!(any(target_os = "macos", windows, target_os = "linux"));

/// Rewrites a `cmd-` keystroke for the host OS (`ctrl-` off macOS).
///
/// gpui's static `KeyBinding::new` can't resolve `secondary-`, so bindings
/// are spelled the macOS way and translated once at startup.
pub fn keys(binding: &'static str) -> &'static str {
    if IS_MAC || !binding.contains("cmd") {
        return binding;
    }
    Box::leak(binding.replace("cmd", "ctrl").into_boxed_str())
}

/// Turns a macOS shortcut label (`⌥⌘P`, `⌘ V`, `⌘↵`) into the host OS
/// convention (`Ctrl+Alt+P`, `Ctrl+V`, `Ctrl+Enter`).
pub fn shortcut(label: &str) -> String {
    if IS_MAC {
        return label.to_string();
    }
    let (mut ctrl, mut alt, mut shift) = (false, false, false);
    let mut key = String::new();
    for c in label.chars() {
        match c {
            '⌘' | '⌃' => ctrl = true,
            '⌥' => alt = true,
            '⇧' => shift = true,
            '↵' => key.push_str("Enter"),
            '⌫' => key.push_str("Backspace"),
            ' ' => {}
            c => key.push(c),
        }
    }
    let mut out = String::new();
    for (on, name) in [(ctrl, "Ctrl+"), (alt, "Alt+"), (shift, "Shift+")] {
        if on {
            out.push_str(name);
        }
    }
    out + &key
}

/// Interface scale the desktop asks for beyond what the windowing system
/// already applies. macOS and Windows scale apps themselves (1.0). On
/// Wayland gpui only sees the monitor scale and misses GNOME's "Large text" /
/// text-scaling-factor, which GTK apps honour; under X11 gpui already reads
/// it through Xft.dpi.
pub fn system_ui_scale() -> f32 {
    static SCALE: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
    *SCALE.get_or_init(|| {
        if !cfg!(target_os = "linux") || std::env::var_os("WAYLAND_DISPLAY").is_none_or(|v| v.is_empty()) {
            return 1.0;
        }
        std::process::Command::new("gsettings")
            .args(["get", "org.gnome.desktop.interface", "text-scaling-factor"])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse::<f32>().ok())
            .filter(|s| (0.5..=3.0).contains(s))
            .unwrap_or(1.0)
    })
}

/// "Show in Finder" and friends, in the current language.
pub fn reveal_label() -> String {
    if cfg!(target_os = "macos") {
        t!("app.reveal.finder")
    } else if cfg!(windows) {
        t!("app.reveal.explorer")
    } else {
        t!("app.reveal.files")
    }
    .into_owned()
}

/// Native separators. aria2 joins paths with `/` on Windows too, and the
/// shell APIs behind reveal/open don't accept those.
pub fn native_path(path: &Path) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(path.to_string_lossy().replace('/', "\\"))
    } else {
        path.to_path_buf()
    }
}

/// Shows `path` selected in the file manager. If it's gone (moved, deleted,
/// or still a `.part` file under another name), opens the nearest folder that
/// exists instead of silently doing nothing.
pub fn reveal(cx: &gpui_kit::App, path: &Path) {
    let path = native_path(path);
    if path.exists() {
        cx.reveal_path(&path);
    } else if let Some(dir) = path.ancestors().skip(1).find(|d| d.is_dir()) {
        cx.open_with_system(dir);
    }
}

/// Opens a file or folder with its default app.
pub fn open(cx: &gpui_kit::App, path: &Path) {
    cx.open_with_system(&native_path(path));
}

/// Whether OS notifications can be posted. macOS only allows it from a
/// signed `.app` bundle; other platforms don't need one.
pub fn system_notifications() -> bool {
    if IS_MAC {
        std::env::current_exe().is_ok_and(|p| p.to_string_lossy().contains(".app/Contents/MacOS"))
    } else {
        true
    }
}

/// Registers YADM with the Linux desktop (a `.desktop` entry and an icon under
/// `~/.local/share`), so notifications, the dock and the app grid show "YADM"
/// with its icon instead of the bare app id. The entry follows the binary if it
/// moves; nothing is rewritten while it already points here.
#[cfg(target_os = "linux")]
pub fn register_desktop_entry() {
    const APP_ID: &str = "dev.yadm.app";
    const ICON: &[u8] = include_bytes!("../../../assets/icon.png");
    let Some(data) = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
    else {
        return;
    };
    let Ok(exe) = std::env::current_exe() else { return };
    let icon = data.join("icons/hicolor/1024x1024/apps").join(format!("{APP_ID}.png"));
    let entry = data.join("applications").join(format!("{APP_ID}.desktop"));
    let exec = exe.to_string_lossy().replace('\\', "\\\\").replace('"', "\\\"");
    let desktop = format!(
        "[Desktop Entry]\nType=Application\nName=YADM\nGenericName=Download Manager\nComment=Fast downloads with aria2, pause, resume and browser integration\n\
         Exec=\"{exec}\"\nIcon={}\nTerminal=false\nCategories=Network;FileTransfer;\nStartupWMClass={APP_ID}\n",
        icon.display()
    );
    let write = |path: &std::path::Path, bytes: &[u8]| -> std::io::Result<()> {
        if std::fs::read(path).is_ok_and(|old| old == bytes) {
            return Ok(());
        }
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, bytes)
    };
    if let Err(e) = write(&icon, ICON).and_then(|_| write(&entry, desktop.as_bytes())) {
        tracing::warn!("could not register desktop entry: {e}");
    }
}

/// Where the unpacked browser extension lives: inside the `.app` bundle on
/// macOS, next to the executable on Windows/Linux, else the repo checkout.
pub fn extension_dir() -> PathBuf {
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let bundled = if IS_MAC { dir.parent().map(|p| p.join("Resources/extension")) } else { Some(dir.join("extension")) };
        if let Some(p) = bundled
            && p.exists()
        {
            return p;
        }
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../extension")
}

/// Formats `path` for display with the home folder shortened to `~`
/// (`USERPROFILE` on Windows, `HOME` elsewhere). Left as-is when the home
/// variable is unset or the path lies outside it.
pub fn tilde_path(path: &Path) -> String {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" });
    tilde_with(path, home.as_deref().map(Path::new))
}

fn tilde_with(path: &Path, home: Option<&Path>) -> String {
    match home.filter(|h| !h.as_os_str().is_empty()).and_then(|h| path.strip_prefix(h).ok()) {
        Some(rest) if rest.as_os_str().is_empty() => "~".into(),
        Some(rest) => format!("~{}{}", std::path::MAIN_SEPARATOR, rest.display()),
        None => path.display().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels() {
        if IS_MAC {
            assert_eq!(shortcut("⌥⌘P"), "⌥⌘P");
            assert_eq!(keys("cmd-alt-p"), "cmd-alt-p");
        } else {
            assert_eq!(shortcut("⌥⌘P"), "Ctrl+Alt+P");
            assert_eq!(shortcut("⌘ V"), "Ctrl+V");
            assert_eq!(shortcut("⌘↵"), "Ctrl+Enter");
            assert_eq!(keys("cmd-shift-o"), "ctrl-shift-o");
            assert_eq!(keys("j"), "j");
        }
    }

    #[test]
    fn tilde() {
        let sep = std::path::MAIN_SEPARATOR;
        let home = Path::new("/home/al");
        assert_eq!(tilde_with(Path::new("/home/al/Downloads"), Some(home)), format!("~{sep}Downloads"));
        assert_eq!(tilde_with(Path::new("/home/al"), Some(home)), "~");
        assert_eq!(tilde_with(Path::new("/home/alice/x"), Some(home)), "/home/alice/x");
        assert_eq!(tilde_with(Path::new("/data/x"), Some(Path::new(""))), "/data/x");
        assert_eq!(tilde_with(Path::new("/data/x"), None), "/data/x");
    }
}
