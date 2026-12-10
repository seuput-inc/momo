//! Every UI-language string the app ships outside the pages, in one catalog (`native_labels.json`): the app menu and
//! the tray this shell builds, the notices it shows, and the dialogs, notifications and coded failures main still
//! raises (`src/main/i18n.ts` `mainT` reads the same file through `i18n-text.ts`, and fills it as `fill` does here).
//! An entry is `{en, ko}`, with an optional `about` saying where its words appear.

use serde::Deserialize;
use std::collections::HashMap;
use std::sync::LazyLock;

/// `UiLanguage` (src/shared/ui-language.ts).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Lang {
    #[default]
    En,
    Ko,
}

impl Lang {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "en" => Some(Self::En),
            "ko" => Some(Self::Ko),
            _ => None,
        }
    }
}

#[derive(Deserialize)]
struct Words {
    en: String,
    ko: String,
}

static LABELS: LazyLock<HashMap<String, Words>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("native_labels.json")).expect("native_labels.json")
});

/// `key`'s words in `lang`. Every key the shell names is in the file: the menu and tray tests build every item.
pub fn text(lang: Lang, key: &str) -> &'static str {
    let words = LABELS
        .get(key)
        .unwrap_or_else(|| panic!("native_labels.json has no {key}"));
    match lang {
        Lang::En => &words.en,
        Lang::Ko => &words.ko,
    }
}

/// `text` with `{name}` filled from `params`, as `fillText` fills it.
pub fn fill(lang: Lang, key: &str, params: &[(&str, &str)]) -> String {
    fill_text(text(lang, key), params)
}

/// `fillText` (`src/shared/fill-text.ts`): one pass (a value is never scanned again), a placeholder filled everywhere
/// it stands, one without a value left as written. `{plural}` is "s" unless `count` is 1, and `{<name>Plural}` the same
/// for any other number, unless the caller passed that slot itself; a value counts as a number when it starts with a
/// digit, and is read with its grouping (",", spaces, "'") taken out ("1+" is more than one).
fn fill_text(template: &str, params: &[(&str, &str)]) -> String {
    let mut filled: Vec<(String, &str)> = params
        .iter()
        .map(|(name, value)| ((*name).to_owned(), *value))
        .collect();
    for (name, value) in params {
        let slot = if *name == "count" {
            "plural".to_owned()
        } else {
            format!("{name}Plural")
        };
        if params.iter().any(|(given, _)| *given == slot) {
            continue;
        }
        let value = value.trim();
        if !value.starts_with(|c: char| c.is_ascii_digit()) {
            continue;
        }
        let number: String = value
            .chars()
            .filter(|c| !matches!(c, ',' | '\'' | '\u{a0}' | '\u{202f}') && !c.is_whitespace())
            .collect();
        let one = number.parse::<f64>().is_ok_and(|n| n == 1.0);
        filled.push((slot, if one { "" } else { "s" }));
    }
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let word = after
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(after.len());
        let value = (word > 0 && after[word..].starts_with('}'))
            .then(|| filled.iter().rev().find(|(name, _)| *name == after[..word]))
            .flatten();
        match value {
            Some((_, value)) => {
                out.push_str(value);
                rest = &after[word + 1..];
            }
            None => {
                out.push('{');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fills_as_fill_text_does() {
        // fill-text.test.ts's rules: one pass, every occurrence, unknown placeholders kept.
        assert_eq!(
            fill_text("{a} and {a} {b}", &[("a", "{b}"), ("c", "x")]),
            "{b} and {b} {b}"
        );
        assert_eq!(fill_text("{a", &[("a", "1")]), "{a");
        assert_eq!(fill_text("{} {a-b}", &[("a", "1")]), "{} {a-b}");
        // Plurals: `{count}` drives `{plural}`, any other number its own `{<name>Plural}`.
        assert_eq!(fill_text("{count} tab{plural}", &[("count", "1")]), "1 tab");
        assert_eq!(
            fill_text("{count} tab{plural}", &[("count", "2")]),
            "2 tabs"
        );
        assert_eq!(
            fill_text("{total} session{totalPlural}", &[("total", "1,204")]),
            "1,204 sessions"
        );
        assert_eq!(fill_text("{n} x{nPlural}", &[("n", "1+")]), "1+ xs");
        assert_eq!(
            fill_text("{n} x{nPlural}", &[("n", "one")]),
            "one x{nPlural}"
        );
        // A slot the caller passes is kept.
        assert_eq!(
            fill_text("{n} x{nPlural}", &[("n", "2"), ("nPlural", "en")]),
            "2 xen"
        );
    }

    #[test]
    fn every_entry_names_the_same_slots_in_each_language() {
        // A `{name}` only one language fills would print as written in the other; plural slots are English-only.
        let slots = |text: &str| -> std::collections::BTreeSet<String> {
            let mut found = std::collections::BTreeSet::new();
            let mut rest = text;
            while let Some(open) = rest.find('{') {
                rest = &rest[open + 1..];
                if let Some(close) = rest.find('}') {
                    let name = &rest[..close];
                    if !name.is_empty()
                        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                        && name != "plural"
                        && !name.ends_with("Plural")
                    {
                        found.insert(name.to_owned());
                    }
                }
            }
            found
        };
        assert!(LABELS.len() > 200, "the catalog holds main's strings too");
        for (key, words) in LABELS.iter() {
            assert!(!words.en.is_empty() && !words.ko.is_empty(), "{key}");
            assert_eq!(slots(&words.en), slots(&words.ko), "{key}");
        }
    }

    #[test]
    fn the_quit_dialog_says_one_in_the_singular() {
        // main's quit confirmation (app-quit.ts): never "1 sessions", "(s)" or "1 windows are".
        let body = |working: &str, total: &str, windows: &str| {
            fill(
                Lang::En,
                "quit.workingBody",
                &[("working", working), ("total", total), ("windows", windows)],
            )
        };
        let one = body("1", "1", "1");
        assert!(one.contains("1 of 1 session,"), "{one}");
        assert!(one.contains("in 1 window."), "{one}");
        assert!(!one.contains("(s)"), "{one}");
        let more = body("2", "3", "2");
        assert!(more.contains("3 sessions"), "{more}");
        assert!(more.contains("2 windows"), "{more}");
    }

    #[test]
    fn the_restart_dialog_counts_its_sessions() {
        let body = |working: &str, total: &str| {
            fill(
                Lang::En,
                "restart.body",
                &[("working", working), ("total", total)],
            )
        };
        assert!(body("1", "1").ends_with("Still working: 1 of 1 session."));
        assert!(body("0", "3").ends_with("Still working: 0 of 3 sessions."));
        assert!(
            fill(
                Lang::Ko,
                "restart.body",
                &[("working", "2"), ("total", "5")]
            )
            .ends_with("세션 5개 중 2개가 아직 실행 중이에요.")
        );
    }
}
