use std::collections::BTreeSet;

use super::*;

/// The `{name}` placeholders in `text`, ignoring order and repetition.
fn placeholders(text: &str) -> BTreeSet<&str> {
    let mut found = BTreeSet::new();
    let mut rest = text;
    while let Some(start) = rest.find('{') {
        rest = &rest[start + 1..];
        let Some(end) = rest.find('}') else { break };
        found.insert(&rest[..end]);
        rest = &rest[end + 1..];
    }
    found
}

#[test]
fn parses_locale_tags() {
    assert_eq!(Locale::from_tag("en"), Some(Locale::English));
    assert_eq!(Locale::from_tag("en_US.UTF-8"), Some(Locale::English));
    assert_eq!(Locale::from_tag("zh-CN"), Some(Locale::SimplifiedChinese));
    assert_eq!(
        Locale::from_tag("zh_CN.UTF-8"),
        Some(Locale::SimplifiedChinese)
    );
    assert_eq!(
        Locale::from_tag("zh-Hans-CN"),
        Some(Locale::SimplifiedChinese)
    );
    assert_eq!(Locale::from_tag("zh"), Some(Locale::SimplifiedChinese));
    assert_eq!(Locale::from_tag("zh-TW"), None);
    assert_eq!(Locale::from_tag("zh-Hant-HK"), None);
    assert_eq!(Locale::from_tag("fr-FR"), None);
    assert_eq!(Locale::from_tag(""), None);
}

#[test]
fn untranslated_strings_fall_back_to_source() {
    let source = "a string that has no translation";
    assert_eq!(tr_in(Locale::SimplifiedChinese, source), source);
    assert_eq!(tr_in(Locale::English, source), source);
}

#[test]
fn context_keys_are_only_used_with_their_context() {
    let source = "a string that only has a contextual translation";
    assert_eq!(tr_ctx("some context", source), source);
    for key in ZH_CN.keys().filter(|key| key.contains('|')) {
        let (_, source) = key.split_once('|').expect("key contains a separator");
        assert_eq!(tr_in(Locale::English, source), source);
    }
}

#[test]
fn english_is_never_translated() {
    for source in ZH_CN.keys() {
        assert_eq!(tr_in(Locale::English, source), source);
    }
}

#[test]
fn translations_keep_the_placeholders_of_their_source() {
    for (source, translation) in ZH_CN.iter() {
        assert_eq!(
            placeholders(source),
            placeholders(translation),
            "placeholders differ between {source:?} and {translation:?}"
        );
    }
}

#[test]
fn translations_are_not_empty() {
    for (source, translation) in ZH_CN.iter() {
        assert!(
            !translation.trim().is_empty(),
            "empty translation for {source:?}"
        );
    }
}
