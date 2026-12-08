//! UI language: one of the shipped translations, chosen in Settings or
//! picked from the OS locale.
//!
//! Strings live in `locales/*.yml` at the workspace root (rust-i18n's
//! `_version: 2` format: every key lists all languages side by side). Each
//! crate that calls `t!` embeds them with its own `rust_i18n::i18n!` (at its
//! root, where `t!` looks for it); the current locale is global, so [`init`]
//! here sets it for all of them.

use crate::{_rust_i18n_translate, _rust_i18n_try_translate};

/// Languages with a translation, as rust-i18n locale tags.
pub const SUPPORTED: [&str; 8] = ["en", "es", "pt-BR", "de", "ru", "zh-CN", "fa", "ar"];

/// Languages offered in Settings: locale tag and the language's own name.
pub const LANGUAGES: [(&str, &str); 8] = [
    ("en", "English"),
    ("es", "Español"),
    ("pt-BR", "Português (Brasil)"),
    ("de", "Deutsch"),
    ("ru", "Русский"),
    ("zh-CN", "简体中文"),
    ("fa", "فارسی"),
    ("ar", "العربية"),
];

/// Sets the UI language at startup: `YADM_LOCALE` (for testing a translation
/// without touching settings), then the user's choice, then the OS locale.
pub fn init(preference: Option<&str>) {
    match std::env::var("YADM_LOCALE").ok().filter(|l| !l.is_empty()) {
        Some(forced) => rust_i18n::set_locale(resolve(&forced)),
        None => set(preference),
    }
}

/// Switches the UI language: a tag from [`LANGUAGES`], or `None` (or an
/// unknown tag) to follow the OS locale.
pub fn set(preference: Option<&str>) {
    rust_i18n::set_locale(effective(preference));
}

/// The language a preference resolves to.
pub fn effective(preference: Option<&str>) -> &'static str {
    preference
        .and_then(|p| SUPPORTED.into_iter().find(|s| *s == p))
        .unwrap_or_else(system)
}

/// The supported language closest to the OS locale.
pub fn system() -> &'static str {
    resolve(&sys_locale::get_locale().unwrap_or_default())
}

/// The language's own name ("Deutsch"), for a tag from [`LANGUAGES`].
pub fn native_name(tag: &str) -> &'static str {
    LANGUAGES.iter().find(|(t, _)| *t == tag).map_or("English", |(_, n)| n)
}

/// Maps an OS locale (`pt_BR.UTF-8`, `zh-Hans-CN`, `fa-IR`, `de`…) to the
/// closest supported tag.
pub fn resolve(os_locale: &str) -> &'static str {
    let tag = os_locale.split(['.', '@']).next().unwrap_or_default().replace('_', "-");
    let mut parts = tag.split('-');
    let lang = parts.next().unwrap_or_default().to_ascii_lowercase();
    match lang.as_str() {
        "es" => "es",
        "pt" => "pt-BR",
        "de" => "de",
        "ru" => "ru",
        // Simplified only: Traditional (zh-Hant, zh-TW, zh-HK…) gets English.
        "zh" => {
            let rest: Vec<String> = parts.map(str::to_ascii_lowercase).collect();
            let simplified = rest.iter().any(|p| p == "hans")
                || (!rest.iter().any(|p| p == "hant") && rest.iter().all(|p| p == "cn" || p == "sg"));
            if simplified { "zh-CN" } else { "en" }
        }
        "fa" => "fa",
        "ar" => "ar",
        _ => "en",
    }
}

/// The current UI language.
pub fn locale() -> String {
    rust_i18n::locale().to_string()
}

/// Whether the current language is written right to left.
pub fn is_rtl() -> bool {
    matches!(&*rust_i18n::locale(), "fa" | "ar")
}

/// CLDR plural category of `n` in `locale`, for integer counts.
pub fn plural_category(locale: &str, n: u64) -> &'static str {
    match locale {
        "ru" => {
            let (m10, m100) = (n % 10, n % 100);
            if m10 == 1 && m100 != 11 {
                "one"
            } else if (2..=4).contains(&m10) && !(12..=14).contains(&m100) {
                "few"
            } else {
                "many"
            }
        }
        "ar" => match (n, n % 100) {
            (0, _) => "zero",
            (1, _) => "one",
            (2, _) => "two",
            (_, 3..=10) => "few",
            (_, 11..=99) => "many",
            _ => "other",
        },
        "zh-CN" | "fa" => "other",
        // en, de, es, pt-BR (pt-BR counts 0 as "one", the others don't).
        "pt-BR" if n <= 1 => "one",
        _ if n == 1 => "one",
        _ => "other",
    }
}

/// Translates a counted message: looks up `key.<category>` for `n` (falling
/// back to `key.other`) and fills in `%{n}`.
pub fn tn(key: &str, n: u64) -> String {
    let locale = rust_i18n::locale();
    let cat = plural_category(&locale, n);
    let msg = _rust_i18n_try_translate(&locale, format!("{key}.{cat}"))
        .or_else(|| _rust_i18n_try_translate(&locale, format!("{key}.other")))
        .map(|m| m.into_owned())
        .unwrap_or_else(|| _rust_i18n_translate(&locale, &format!("{key}.other")).into_owned());
    msg.replace("%{n}", &n.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::_rust_i18n_backend;
    use std::collections::BTreeSet;

    #[test]
    fn resolves_os_locales() {
        assert_eq!(resolve("pt_BR.UTF-8"), "pt-BR");
        assert_eq!(resolve("pt-PT"), "pt-BR");
        assert_eq!(resolve("zh-Hans-CN"), "zh-CN");
        assert_eq!(resolve("zh_CN.UTF-8"), "zh-CN");
        assert_eq!(resolve("zh-SG"), "zh-CN");
        assert_eq!(resolve("zh"), "zh-CN");
        assert_eq!(resolve("zh_TW"), "en");
        assert_eq!(resolve("zh-Hant-HK"), "en");
        assert_eq!(resolve("fa-IR"), "fa");
        assert_eq!(resolve("ar_SA.UTF-8"), "ar");
        assert_eq!(resolve("de"), "de");
        assert_eq!(resolve("ru_RU@euro"), "ru");
        assert_eq!(resolve("ja_JP"), "en");
        assert_eq!(resolve("C"), "en");
        assert_eq!(resolve(""), "en");
    }

    #[test]
    fn translates() {
        assert_eq!(rust_i18n::t!("format.relative.now", locale = "fa"), "اکنون");
        assert_eq!(rust_i18n::t!("format.month.3", locale = "de"), "März");
        assert_eq!(rust_i18n::t!("format.relative.now", locale = "ja"), "now");
    }

    #[test]
    fn preference_beats_system() {
        assert_eq!(effective(Some("fa")), "fa");
        assert_eq!(effective(Some("xx")), system());
        assert_eq!(effective(None), system());
        assert!(LANGUAGES.iter().map(|(t, _)| *t).eq(SUPPORTED));
    }

    #[test]
    fn plural_categories() {
        assert_eq!(plural_category("en", 1), "one");
        assert_eq!(plural_category("en", 0), "other");
        assert_eq!(plural_category("pt-BR", 0), "one");
        assert_eq!(plural_category("ru", 21), "one");
        assert_eq!(plural_category("ru", 11), "many");
        assert_eq!(plural_category("ru", 22), "few");
        assert_eq!(plural_category("ru", 25), "many");
        assert_eq!(plural_category("ar", 2), "two");
        assert_eq!(plural_category("ar", 103), "few");
        assert_eq!(plural_category("ar", 111), "many");
        assert_eq!(plural_category("ar", 100), "other");
        assert_eq!(plural_category("fa", 1), "other");
    }

    /// Every English key has a translation in every language, and no language
    /// has keys English lacks. Plural keys only need the categories their
    /// language uses, so they're compared by base key.
    #[test]
    fn translations_are_complete() {
        let backend = _rust_i18n_backend();
        let keys = |locale: &str| -> BTreeSet<String> {
            backend
                .messages_for_locale(locale)
                .unwrap_or_default()
                .into_iter()
                .map(|(k, _)| {
                    let k = k.to_string();
                    match k.rsplit_once('.') {
                        Some((base, "zero" | "one" | "two" | "few" | "many" | "other")) => base.to_string(),
                        _ => k,
                    }
                })
                .collect()
        };
        let en = keys("en");
        assert!(!en.is_empty(), "no English strings found");
        for locale in SUPPORTED.into_iter().skip(1) {
            let other = keys(locale);
            let missing: Vec<_> = en.difference(&other).collect();
            let extra: Vec<_> = other.difference(&en).collect();
            assert!(missing.is_empty(), "{locale} lacks {missing:?}");
            assert!(extra.is_empty(), "{locale} has unknown keys {extra:?}");
        }
    }

    /// Each translation uses the same `%{…}` placeholders as English; a
    /// dropped or misspelled one would show up raw in the UI.
    #[test]
    fn placeholders_match() {
        let backend = _rust_i18n_backend();
        let vars = |s: &str| -> BTreeSet<String> {
            s.split("%{").skip(1).filter_map(|p| p.split_once('}')).map(|(v, _)| v.to_string()).collect()
        };
        let en: Vec<_> = backend.messages_for_locale("en").unwrap_or_default();
        let mut bad = Vec::new();
        for locale in SUPPORTED.into_iter().skip(1) {
            for (key, en_msg) in &en {
                let want = vars(en_msg);
                // Plural forms: compare against English's `other` form, and let
                // a form leave out `%{n}` ("one file", Arabic "two files").
                let (base, plural) = match key.rsplit_once('.') {
                    Some((b, "zero" | "one" | "two" | "few" | "many" | "other")) => (b, true),
                    _ => (key.as_ref(), false),
                };
                let cats: &[&str] = if plural { &["zero", "one", "two", "few", "many", "other"] } else { &[""] };
                for cat in cats {
                    let k = if plural { format!("{base}.{cat}") } else { key.to_string() };
                    let Some(msg) = backend.translate(locale, &k) else { continue };
                    let mut got = vars(&msg);
                    if plural {
                        got.insert("n".into());
                    }
                    let mut want = want.clone();
                    if plural {
                        want.insert("n".into());
                    }
                    if got != want {
                        bad.push(format!("{locale} {k}: {got:?} vs en {want:?}"));
                    }
                }
            }
        }
        bad.sort();
        bad.dedup();
        assert!(bad.is_empty(), "placeholder mismatches:\n{}", bad.join("\n"));
    }

    /// Every counted message has the `other` form plus the categories its
    /// language needs.
    #[test]
    fn plural_forms_are_complete() {
        let backend = _rust_i18n_backend();
        let needed = |locale: &str| -> &[&str] {
            match locale {
                "ru" => &["one", "few", "many"],
                "ar" => &["zero", "one", "two", "few", "many", "other"],
                "zh-CN" | "fa" => &["other"],
                _ => &["one", "other"],
            }
        };
        let en = backend.messages_for_locale("en").unwrap_or_default();
        let bases: BTreeSet<String> = en
            .iter()
            .filter_map(|(k, _)| k.strip_suffix(".other").map(str::to_string))
            .collect();
        for locale in SUPPORTED {
            for base in &bases {
                for cat in needed(locale) {
                    let key = format!("{base}.{cat}");
                    assert!(backend.translate(locale, &key).is_some(), "{locale} lacks {key}");
                }
            }
        }
    }
}
