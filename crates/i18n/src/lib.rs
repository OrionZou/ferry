//! Localization of user-facing strings.
//!
//! Translations are keyed by the English source string, so call sites keep their English text
//! and wrap it in [`tr`] (or [`tr!`] when values are interpolated). A string with no entry in the
//! active locale's table is shown in English, which lets the UI be translated incrementally.
//!
//! Only translate text that is shown to the user. Identifiers that are persisted, sent over the
//! network, or compared in code (binding names, settings keys, telemetry names) must stay in
//! English.

use std::collections::HashMap;
use std::fmt::Display;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::LazyLock;

/// A language the UI can be displayed in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Locale {
    #[default]
    English = 0,
    SimplifiedChinese = 1,
}

impl Locale {
    pub const ALL: [Locale; 2] = [Locale::English, Locale::SimplifiedChinese];

    /// The BCP 47 tag for this locale.
    pub fn tag(self) -> &'static str {
        match self {
            Locale::English => "en",
            Locale::SimplifiedChinese => "zh-CN",
        }
    }

    /// The name of the language, written in that language.
    pub fn native_name(self) -> &'static str {
        match self {
            Locale::English => "English",
            Locale::SimplifiedChinese => "简体中文",
        }
    }

    /// Parses a BCP 47 tag (`zh-Hans-CN`) or POSIX locale name (`zh_CN.UTF-8`).
    ///
    /// Returns `None` for languages the UI has no translation for. Traditional Chinese is not
    /// mapped to Simplified Chinese.
    pub fn from_tag(tag: &str) -> Option<Locale> {
        let tag = tag.split(['.', '@']).next().unwrap_or_default();
        let mut subtags = tag.split(['-', '_']).map(str::to_ascii_lowercase);
        match subtags.next()?.as_str() {
            "en" => Some(Locale::English),
            "zh" => {
                let is_traditional =
                    subtags.any(|subtag| matches!(subtag.as_str(), "hant" | "tw" | "hk" | "mo"));
                (!is_traditional).then_some(Locale::SimplifiedChinese)
            }
            _ => None,
        }
    }

    /// The first of the operating system's preferred languages that the UI supports, or English
    /// if none of them are.
    pub fn from_system() -> Locale {
        sys_locale::get_locales()
            .find_map(|tag| Locale::from_tag(&tag))
            .unwrap_or_default()
    }

    fn from_u8(value: u8) -> Locale {
        match value {
            1 => Locale::SimplifiedChinese,
            _ => Locale::English,
        }
    }

    fn table(self) -> Option<&'static HashMap<String, String>> {
        match self {
            Locale::English => None,
            Locale::SimplifiedChinese => Some(&ZH_CN),
        }
    }
}

static CURRENT_LOCALE: AtomicU8 = AtomicU8::new(Locale::English as u8);

static ZH_CN: LazyLock<HashMap<String, String>> =
    LazyLock::new(|| parse_table(include_str!("../locales/zh-CN.json")));

fn parse_table(json: &str) -> HashMap<String, String> {
    serde_json::from_str(json).expect("locale table is a JSON object of strings")
}

/// Sets the locale used by [`tr`] for the whole process.
pub fn set_locale(locale: Locale) {
    CURRENT_LOCALE.store(locale as u8, Ordering::Relaxed);
}

/// The locale currently used by [`tr`].
pub fn current_locale() -> Locale {
    Locale::from_u8(CURRENT_LOCALE.load(Ordering::Relaxed))
}

/// Returns `source` translated into the current locale, or `source` itself if the current locale
/// has no translation for it.
pub fn tr(source: &str) -> &str {
    tr_in(current_locale(), source)
}

/// Like [`tr`], for an explicit locale.
pub fn tr_in(locale: Locale, source: &str) -> &str {
    locale
        .table()
        .and_then(|table| table.get(source))
        .map_or(source, String::as_str)
}

/// Like [`tr`], for a source string whose translation depends on where it is used (for example
/// "Light" as a theme mode versus a font weight).
///
/// The catalogue key is `"{context}|{source}"`. Falls back to [`tr`] of `source` when the current
/// locale has no entry for that key.
pub fn tr_ctx<'a>(context: &str, source: &'a str) -> &'a str {
    current_locale()
        .table()
        .and_then(|table| table.get(&format!("{context}|{source}")))
        .map_or_else(|| tr(source), String::as_str)
}

/// Translates `template` and substitutes each `{name}` placeholder with its value.
///
/// Prefer the [`tr!`] macro, which builds `args` for you.
pub fn tr_with_args(template: &str, args: &[(&str, &dyn Display)]) -> String {
    let mut result = tr(template).to_owned();
    for (name, value) in args {
        result = result.replace(&format!("{{{name}}}"), &value.to_string());
    }
    result
}

/// Translates a string into the current locale.
///
/// `tr!("Close tab")` returns a `&str`. With named arguments, as in
/// `tr!("Close {count} tabs", count = tabs.len())`, it returns a `String` with each `{name}`
/// placeholder substituted. Placeholders are matched by name, so a translation may reorder them.
#[macro_export]
macro_rules! tr {
    ($source:expr $(,)?) => {
        $crate::tr($source)
    };
    ($template:expr, $($name:ident = $value:expr),+ $(,)?) => {
        $crate::tr_with_args($template, &[$((stringify!($name), &$value as &dyn ::std::fmt::Display)),+])
    };
}

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;
