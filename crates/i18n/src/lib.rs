//! Desktop UI localisation for BoxCraft.
//!
//! Catalogs are embedded at compile time so AppImage, DMG and Windows packages need no extra
//! data files. English is the source language; other locales map an English source string to its
//! translation. The catalog keys are the exact English literals in the UI source, which keeps
//! translation review and fallback trivial: an untranslated string is displayed verbatim.
//!
//! Two helpers cover the two shapes of UI text:
//! - [`tr`] for plain `&'static str` literals.
//! - [`tf!`] for `format!` calls: both the English and translated format strings are compile-time
//!   literals, so Rust checks placeholders and format specifiers in both languages.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU8, Ordering};

use craft_i18n::{I18n, Lang};

/// A language the desktop UI can display.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(u8)]
pub enum Locale {
    /// The source language, also the fallback for untranslated strings.
    #[default]
    En = 0,
    /// Simplified Chinese (简体中文).
    ZhHans = 1,
}

impl Locale {
    /// Stable identifier stored in `ui.language`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::ZhHans => "zh-hans",
        }
    }

    /// Display name in its own language, for the language selector.
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::En => "English",
            Self::ZhHans => "简体中文",
        }
    }

    /// Parse a preference value or environment tag. Unknown values fall back to English.
    pub fn parse(value: &str) -> Option<Self> {
        let value = value.trim().to_ascii_lowercase().replace('_', "-");
        match value.as_str() {
            "en" | "en-us" | "en-gb" => Some(Self::En),
            "zh" | "zh-hans" | "zh-cn" | "zh-sg" | "zh-hant" | "zh-tw" | "zh-hk" => Some(Self::ZhHans),
            _ => None,
        }
    }

    /// The language implied by `LANG` / `LC_ALL` / `LC_MESSAGES`, or `BOXCRAFT_LANG` first.
    pub fn from_env() -> Self {
        let mut candidates = Vec::new();
        if let Ok(lang) = std::env::var("BOXCRAFT_LANG") {
            candidates.push(lang);
        }
        for key in ["LC_ALL", "LC_MESSAGES", "LANG"] {
            if let Ok(value) = std::env::var(key) {
                candidates.push(value);
            }
        }
        match Self::from_candidates(candidates) {
            Some(locale) => locale,
            None => Self::native(),
        }
    }

    /// Resolve the first non-empty environment locale; an unsupported value falls back to English.
    fn from_candidates<I, S>(candidates: I) -> Option<Self>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        for value in candidates {
            let value = value.as_ref();
            // Check the original value before removing the suffix: `LC_ALL=.UTF-8` is a
            // non-empty setting and must fall back to English rather than defer to `LANG`.
            if value.trim().is_empty() {
                continue;
            }
            // "zh_CN.UTF-8" -> "zh_CN" -> "zh-cn"
            let tag = value.split(['.', '@']).next().unwrap_or(value);
            // Only the first effective locale decides: an unsupported `LC_ALL=C`
            // must fall back to English, not pick up `LANG=zh_CN.UTF-8`.
            return Some(Self::from_preferred_locales([tag]));
        }
        None
    }

    /// Native OS UI language when no locale environment variable is set.
    fn native() -> Self {
        Self::from_preferred_locales(sys_locale::get_locales())
    }

    /// Pick the first supported language in OS preference order (Windows MUI / macOS AppleLanguages).
    fn from_preferred_locales<I, S>(locales: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        for entry in locales {
            let entry = entry.as_ref();
            // "zh-Hans-CN" -> "zh"; "en-US" -> "en"
            let subtag = entry.split(['-', '_']).next().unwrap_or(entry);
            if let Some(locale) = Self::parse(subtag) {
                return locale;
            }
        }
        Self::En
    }

    /// Resolve the saved preference with an optional `BOXCRAFT_LANG` override.
    /// Empty or whitespace-only overrides count as unset and keep the saved language.
    fn resolve(preference: &str, override_value: Option<&str>, from_env: impl FnOnce() -> Self) -> Self {
        if override_value.is_some_and(|value| !value.trim().is_empty()) {
            return from_env();
        }
        match preference.trim().to_ascii_lowercase().as_str() {
            "system" | "" => from_env(),
            other => Self::parse(other).unwrap_or(Self::En),
        }
    }
}

static CURRENT: AtomicU8 = AtomicU8::new(Locale::En as u8);

/// Set the active UI language. Takes effect on the next [`tr`] / [`tf!`] call and on redraw.
pub fn set(locale: Locale) {
    CURRENT.store(locale as u8, Ordering::Relaxed);
}

/// The active UI language.
pub fn current() -> Locale {
    match CURRENT.load(Ordering::Relaxed) {
        1 => Locale::ZhHans,
        _ => Locale::En,
    }
}

/// Resolve `ui.language` (`system`, `en`, `zh-hans`) and apply it process-wide.
/// A non-empty `BOXCRAFT_LANG` always takes precedence over the saved preference.
pub fn init(preference: &str) -> Locale {
    let locale = Locale::resolve(preference, std::env::var("BOXCRAFT_LANG").ok().as_deref(), Locale::from_env);
    set(locale);
    locale
}

type Catalog = HashMap<&'static str, &'static str>;

static ZH_HANS: LazyLock<Catalog> = LazyLock::new(|| {
    // Parse into owned strings first: entries with JSON escapes (`\"`, `\n`) cannot be
    // deserialized as borrowed `&'static str`, which would silently empty the whole catalog.
    let owned: HashMap<String, String> =
        serde_json::from_str(include_str!("../locales/zh-Hans.json")).unwrap_or_default();
    owned
        .into_iter()
        .map(|(key, value)| {
            (Box::leak(key.into_boxed_str()) as &'static str, Box::leak(value.into_boxed_str()) as &'static str)
        })
        .collect()
});

fn catalog(locale: Locale) -> Option<&'static Catalog> {
    match locale {
        Locale::En => None,
        Locale::ZhHans => Some(&ZH_HANS),
    }
}

/// Look up `source` in the active catalog, returning `source` unchanged when there is no translation.
/// `source` is `&'static str` so the result can be used anywhere a string literal was accepted.
pub fn tr(source: &'static str) -> &'static str {
    catalog(current()).and_then(|entries| entries.get(source)).copied().unwrap_or(source)
}

/// Look up a non-static label or message in the active catalog, returning `source` unchanged when
/// there is no translation. Used by shared UI helpers so call sites that pass a `&'static str` from
/// a data model still get translated without changing their signatures.
pub fn tr_str(source: &str) -> &str {
    catalog(current()).and_then(|entries| entries.get(source)).copied().unwrap_or(source)
}

/// Look up `source` specifically in Simplified Chinese. Used by tests and tooling.
pub fn tr_zh_hans(source: &str) -> Option<&'static str> {
    ZH_HANS.get(source).copied()
}

/// Number of entries in the Simplified Chinese catalog.
pub fn zh_hans_len() -> usize {
    ZH_HANS.len()
}

/// The `craft-i18n` catalog shared with `craft-ui` word sets and library widgets.
/// Generated from the same translations as the JSON catalog above, in the TSV format
/// `craft-i18n` reads, so `tr()` and `words!` never disagree.
static CRAFT_EMBEDDED: &craft_i18n::Embedded = &[("zh-hans", "", include_str!("../locales/zh-Hans.tsv"))];

static CRAFT_I18N: LazyLock<Arc<I18n>> = LazyLock::new(|| {
    let (i18n, _problems) = I18n::new(CRAFT_EMBEDDED, &["zh-hans"]);
    Arc::new(i18n)
});

/// The shared catalog handle to install on `craft_host::Host`.
pub fn craft_i18n() -> Arc<I18n> {
    Arc::clone(&CRAFT_I18N)
}

/// The active language in `craft-i18n` terms.
pub fn craft_lang() -> Lang {
    match current() {
        Locale::ZhHans => CRAFT_I18N.from_code("zh-hans").unwrap_or(Lang::EN),
        Locale::En => Lang::EN,
    }
}

/// Format a localised message, choosing between two compile-time format literals.
///
/// Keeping both literals inside `format!` means Rust validates placeholders and format
/// specifiers (`{}`, `{name}`, `{:.1}`, `:?`) for every language at compile time.
#[macro_export]
macro_rules! tf {
    ($en:literal, $zh:literal $(,)?) => {
        if $crate::current() == $crate::Locale::ZhHans {
            ::std::format!($zh)
        } else {
            ::std::format!($en)
        }
    };
    ($en:literal, $zh:literal, $($arg:tt)+) => {
        if $crate::current() == $crate::Locale::ZhHans {
            ::std::format!($zh, $($arg)+)
        } else {
            ::std::format!($en, $($arg)+)
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static LOCALE_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn english_is_the_default_and_untranslated_strings_pass_through() {
        let _guard = LOCALE_TEST_LOCK.lock().unwrap();
        set(Locale::En);
        assert_eq!(tr("Back"), "Back");
        assert_eq!(tr("A string that is not in the catalog"), "A string that is not in the catalog");
    }

    #[test]
    fn parse_accepts_common_tags_and_rejects_unknown() {
        assert_eq!(Locale::parse("zh_CN"), Some(Locale::ZhHans));
        assert_eq!(Locale::parse("zh-Hans"), Some(Locale::ZhHans));
        assert_eq!(Locale::parse("en-US"), Some(Locale::En));
        assert_eq!(Locale::parse("fr-FR"), None);
    }

    #[test]
    fn first_non_empty_env_locale_decides_including_suffix_only_values() {
        assert_eq!(Locale::from_candidates([".UTF-8", "zh_CN.UTF-8"]), Some(Locale::En));
        assert_eq!(Locale::from_candidates(["C", "zh_CN.UTF-8"]), Some(Locale::En));
        assert_eq!(Locale::from_candidates(["", "zh_CN.UTF-8"]), Some(Locale::ZhHans));
        assert_eq!(Locale::from_candidates(["zh-Hans-CN", "en-US"]), Some(Locale::ZhHans));
        assert_eq!(Locale::from_candidates(["zh_Hans_CN.UTF-8", "en-US"]), Some(Locale::ZhHans));
        assert_eq!(Locale::from_candidates(Vec::<String>::new()), None);
    }

    #[test]
    fn preferred_locales_follow_priority_order() {
        assert_eq!(Locale::from_preferred_locales(["en-US", "zh-Hans-CN"]), Locale::En);
        assert_eq!(Locale::from_preferred_locales(["fr-FR", "zh-Hans-CN"]), Locale::ZhHans);
        assert_eq!(Locale::from_preferred_locales(["zh-Hans-CN", "en-US"]), Locale::ZhHans);
        assert_eq!(Locale::from_preferred_locales(Vec::<String>::new()), Locale::En);
    }

    #[test]
    fn empty_override_keeps_saved_language() {
        assert_eq!(Locale::resolve("en", Some(""), || Locale::ZhHans), Locale::En);
        assert_eq!(Locale::resolve("en", Some("  \t "), || Locale::ZhHans), Locale::En);
        assert_eq!(Locale::resolve("zh-hans", Some(""), || Locale::ZhHans), Locale::ZhHans);
        assert_eq!(Locale::resolve("en", Some("zh-hans"), || Locale::ZhHans), Locale::ZhHans);
        assert_eq!(Locale::resolve("system", Some(""), || Locale::ZhHans), Locale::ZhHans);
    }

    #[test]
    fn catalog_has_no_empty_translations_or_nbsp() {
        assert!(ZH_HANS.len() > 1000, "zh-Hans catalog looks empty or truncated: {} entries", ZH_HANS.len());
        for (key, value) in ZH_HANS.iter() {
            assert!(!value.trim().is_empty(), "empty translation for {key:?}");
            assert!(!value.contains('\u{00a0}'), "NBSP in translation for {key:?}");
        }
    }

    #[test]
    fn format_macro_selects_language_with_both_literals_checked() {
        let _guard = LOCALE_TEST_LOCK.lock().unwrap();
        let count = 3;
        set(Locale::En);
        assert_eq!(tf!("{count} machines", "{count} 台虚拟机"), "3 machines");
        set(Locale::ZhHans);
        assert_eq!(tf!("{count} machines", "{count} 台虚拟机"), "3 台虚拟机");
        set(Locale::En);
    }

    #[test]
    fn craft_catalog_parses_cleanly_and_matches_json() {
        let _guard = LOCALE_TEST_LOCK.lock().unwrap();
        assert!(CRAFT_I18N.check_all().is_empty(), "craft-i18n TSV catalog has bad rows");
        set(Locale::ZhHans);
        assert_eq!(tr("Get started"), "入门");
        assert_eq!(CRAFT_I18N.t(craft_lang(), "Get started"), "入门");
        assert_eq!(CRAFT_I18N.t(craft_lang(), "Download ISO..."), "下载 ISO...");
        set(Locale::En);
    }
}
