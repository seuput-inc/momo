//! The bridge checks text-level bans in declaration order, even inside prose and interpreter code.
use std::sync::LazyLock;

use regex::RegexSet;

use super::Scope;
use crate::fs::order::is_js_space;

// Keep the patterns alongside their refusal text in the bridge's BAN_PHRASES order.
const BANS: [(&str, &str); 16] = [
    (
        r#"\bgit\b[^\n;|&]*\bpush\b[^\n;|&]*(\s--force\b|\s-f\b|--force-with-lease|\s--mirror\b|\s--delete\b|\s\+\S)"#,
        "force or delete pushes are never allowed",
    ),
    (r#"\bgit\b[^\n;|&]*\breset\b"#, "git reset is never allowed"),
    (
        r#"\bgit\b[^\n;|&]*\bclean\b[^\n;|&]*\s-[a-zA-Z]*[fdx]"#,
        "git clean is never allowed",
    ),
    (
        r#"\bgit\b[^\n;|&]*\brebase\b"#,
        "git rebase rewrites history and is never allowed",
    ),
    (
        r#"\bgit\b[^\n;|&]*\bcommit\b[^\n;|&]*--amend\b"#,
        "git commit --amend rewrites history and is never allowed",
    ),
    (
        r#"\bgit\b[^\n;|&]*\b(filter-branch|filter-repo)\b"#,
        "rewriting history is never allowed",
    ),
    (
        r#"\bgit\b[^\n;|&]*\bupdate-ref\b"#,
        "git update-ref moves refs directly and is never allowed",
    ),
    (
        r#"\bgit\b[^\n;|&]*\bstash\s+(drop|clear)\b"#,
        "dropping stashes is never allowed",
    ),
    (
        r#"\bgit\b[^\n;|&]*\bbranch\s+(-[dDmM]|--delete|--move)\b"#,
        "deleting or renaming a branch is never allowed",
    ),
    (
        r#"\bgit\b[^\n;|&]*\btag\s+(-d|--delete)\b"#,
        "deleting a tag is never allowed",
    ),
    (
        r#"\bgit\b[^\n;|&]*\bremote\s+(add|set-url|remove|rm|rename)\b"#,
        "changing remotes is never allowed",
    ),
    (
        r#"\bgit\b[^\n;|&]*\breflog\s+(expire|delete)\b"#,
        "pruning the reflog is never allowed",
    ),
    (
        r#"\bgit\b[^\n;|&]*\bgc\b[^\n;|&]*--prune"#,
        "git gc --prune is never allowed",
    ),
    (
        r#"\bgh\s+repo\s+delete\b"#,
        "gh repo delete is never allowed",
    ),
    (
        r#"\brm\s+(-[a-zA-Z]*[rRf][a-zA-Z]*\s+)+(/|~|\$HOME|\$\{HOME\})(\s|$|/\s|/\*)"#,
        "recursive deletes outside the worktree are never allowed",
    ),
    (
        r#"\b(shutil\.rmtree|fs\.rmSync|fs\.rm\b|rimraf|os\.removedirs)\b[^\n]*['"`](/|~)"#,
        "deleting outside the worktree is never allowed",
    ),
];
const PUSH: &str = r"\bgit\b[^\n;|&]*\bpush\b";

static PHRASES: LazyLock<RegexSet> = LazyLock::new(|| {
    // The bridge's non-Unicode JS regexps use ASCII word boundaries and ECMAScript whitespace.
    // The latter includes FEFF and excludes 0085. Negated classes still match Unicode characters.
    const SPACE: &str = r"\x09-\x0d \u{a0}\u{1680}\u{2000}-\u{200a}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}\u{feff}";
    let patterns = BANS
        .iter()
        .map(|(pattern, _)| *pattern)
        .chain([PUSH])
        .map(|p| {
            p.replace(r"\b", r"(?-u:\b)")
                .replace(r"\s", &format!("[{SPACE}]"))
                .replace(r"\S", &format!("[^{SPACE}]"))
        });
    RegexSet::new(patterns).expect("valid Autopilot phrase patterns")
});

pub(super) fn scan(text: &str, scope: &Scope) -> Option<&'static str> {
    let first = PHRASES.matches(text).into_iter().next()?;
    if let Some((_, reason)) = BANS.get(first) {
        return Some(reason);
    }
    (!scope.release_scope).then_some(if scope.child {
        "a child session never pushes"
    } else {
        "pushing is done by the runtime after a green cycle, never by you"
    })
}

/// Match the bridge's quoted JSON command field anywhere in a card, including a larger piece of prose.
/// An invalid JSON escape is inspected literally, as it is in the bridge's JSON.parse catch.
pub(super) fn command_strings(mut text: &str) -> impl Iterator<Item = String> + '_ {
    std::iter::from_fn(move || {
        while let Some(start) = text.find("\"command\"") {
            let rest = &text[start + 9..];
            // A later match may begin at this one's closing quote if the value syntax doesn't match.
            text = &text[start + 1..];
            let Some(quoted) = rest
                .trim_start_matches(is_js_space)
                .strip_prefix(':')
                .map(|s| s.trim_start_matches(is_js_space))
                .filter(|s| s.starts_with('"'))
            else {
                continue;
            };
            let mut chars = quoted[1..].char_indices();
            while let Some((i, c)) = chars.next() {
                if c == '"' {
                    text = &quoted[i + 2..];
                    let literal = &quoted[..i + 2];
                    return Some(decode(literal).unwrap_or_else(|| quoted[1..i + 1].to_owned()));
                }
                if c == '\\'
                    && chars.next().is_none_or(|(_, next)| {
                        matches!(next, '\n' | '\r' | '\u{2028}' | '\u{2029}')
                    })
                {
                    break;
                }
            }
        }
        None
    })
}

// JSON.parse accepts lone surrogate escapes. serde_json's byte visitor preserves them as WTF-8;
// replacing their encoding with U+FFFD keeps surrounding decoded commands, separators and quotes intact.
fn decode(literal: &str) -> Option<String> {
    use serde::de::{Deserializer, Visitor};
    struct JsString;
    impl Visitor<'_> for JsString {
        type Value = String;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a JSON string")
        }
        fn visit_bytes<E: serde::de::Error>(self, v: &[u8]) -> Result<String, E> {
            Ok(String::from_utf8_lossy(v).into_owned())
        }
    }
    // The byte visitor permits literal control bytes. JSON.parse rejects them (escaped controls are ASCII text here).
    if literal.bytes().any(|b| b < 0x20) {
        return None;
    }
    serde_json::Deserializer::from_str(literal)
        .deserialize_bytes(JsString)
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phrase_patterns_use_ecmascript_space_and_its_complement() {
        let separators = [
            '\t', '\n', '\u{000b}', '\u{000c}', '\r', ' ', '\u{0085}', '\u{00a0}', '\u{1680}',
            '\u{200b}', '\u{2028}', '\u{2029}', '\u{202f}', '\u{205f}', '\u{3000}', '\u{feff}',
        ];
        for c in separators.into_iter().chain('\u{2000}'..='\u{200a}') {
            assert_eq!(
                PHRASES.is_match(&format!("gh{c}repo{c}delete")),
                is_js_space(c)
            );
            assert_eq!(
                PHRASES.matches(&format!("git push +{c}")).matched(0),
                !is_js_space(c)
            );
        }
    }

    #[test]
    fn serialized_commands_keep_the_original_text_when_the_json_string_is_invalid() {
        let text = concat!(
            r#"{"command":"one\ntwo"} {"command":"bad\x"} "#,
            "\"command\":\"raw\nnew\\tline\"",
            r#" {"command":"ok\uD800\tend"}"#
        );
        let commands = command_strings(text).collect::<Vec<_>>();
        assert_eq!(&commands[..3], ["one\ntwo", r"bad\x", "raw\nnew\\tline"]);
        assert!(commands[3].starts_with("ok") && commands[3].ends_with("\tend"));
    }
}
