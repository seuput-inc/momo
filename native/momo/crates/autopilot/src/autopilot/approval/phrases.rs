//! The bridge scans phrases even inside prose or inline interpreter code, before judging shell syntax.
//! Its word boundaries are ASCII, its whitespace is ECMAScript's and its first matching rule wins.
use super::Scope;
use crate::fs::order::is_js_space;

fn word_byte(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

fn ends_word(rest: &str) -> bool {
    !rest.as_bytes().first().is_some_and(|b| word_byte(*b))
}

// `needle` begins and ends in a word character, and both ends must be word boundaries.
fn words<'a>(s: &'a str, needle: &'a str) -> impl Iterator<Item = usize> + 'a {
    s.match_indices(needle).filter_map(move |(i, _)| {
        let end = i + needle.len();
        ((i == 0 || !word_byte(s.as_bytes()[i - 1])) && ends_word(&s[end..])).then_some(end)
    })
}

fn after_space(s: &str) -> Option<&str> {
    let after = s.trim_start_matches(is_js_space);
    (after.len() < s.len()).then_some(after)
}

fn starts_word_ending(s: &str, word: &str) -> bool {
    s.strip_prefix(word).is_some_and(ends_word)
}

const SEPARATORS: [char; 4] = ['\n', ';', '|', '&'];

fn git_flags(text: &str, pushing: bool) -> bool {
    let end = text.find(SEPARATORS).unwrap_or(text.len());
    if pushing && text[..end].contains("--force-with-lease") {
        return true;
    }
    // The bridge's [^\n;|&]* stops before the newline, but the following \s can consume it.
    text.char_indices()
        .take_while(|(i, _)| *i <= end)
        .filter(|(_, c)| is_js_space(*c))
        .any(|(i, c)| {
            let after = &text[i + c.len_utf8()..];
            if pushing {
                ["--force", "-f", "--mirror", "--delete"]
                    .iter()
                    .any(|flag| starts_word_ending(after, flag))
                    || after
                        .strip_prefix('+')
                        .and_then(|s| s.chars().next())
                        .is_some_and(|c| !is_js_space(c))
            } else {
                after.strip_prefix('-').is_some_and(|s| {
                    s.bytes()
                        .take_while(u8::is_ascii_alphabetic)
                        .any(|b| matches!(b, b'f' | b'd' | b'x'))
                })
            }
        })
}

const GIT_REASONS: [&str; 13] = [
    "force or delete pushes are never allowed",
    "git reset is never allowed",
    "git clean is never allowed",
    "git rebase rewrites history and is never allowed",
    "git commit --amend rewrites history and is never allowed",
    "rewriting history is never allowed",
    "git update-ref moves refs directly and is never allowed",
    "dropping stashes is never allowed",
    "deleting or renaming a branch is never allowed",
    "deleting a tag is never allowed",
    "changing remotes is never allowed",
    "pruning the reflog is never allowed",
    "git gc --prune is never allowed",
];

fn git_phrases(text: &str) -> (Option<&'static str>, bool) {
    let mut first = GIT_REASONS.len();
    let mut push = false;
    let mut offset = 0;
    for segment in text.split(SEPARATORS) {
        let start = offset;
        offset += segment.len() + 1;
        let Some(after_git) = words(segment, "git").next() else {
            continue;
        };
        let full = &text[start + after_git..];
        let fragment = &segment[after_git..];
        if let Some(at) = words(fragment, "push").next() {
            push = true;
            if git_flags(&full[at..], true) {
                return (Some(GIT_REASONS[0]), true);
            }
        }
        let has = |needle| words(fragment, needle).next().is_some();
        let suffix = |word| words(fragment, word).next().map(|end| &fragment[end..]);
        for (rank, matched) in [
            (1, has("reset")),
            (
                2,
                words(fragment, "clean")
                    .next()
                    .is_some_and(|at| git_flags(&full[at..], false)),
            ),
            (3, has("rebase")),
            (
                4,
                suffix("commit").is_some_and(|s| {
                    s.match_indices("--amend")
                        .any(|(i, _)| ends_word(&s[i + 7..]))
                }),
            ),
            (5, has("filter-branch") || has("filter-repo")),
            (6, has("update-ref")),
        ] {
            if matched {
                first = first.min(rank);
            }
        }
        for (rank, verb, values) in [
            (7, "stash", &["drop", "clear"][..]),
            (8, "branch", &["-d", "-D", "-m", "-M", "--delete", "--move"]),
            (9, "tag", &["-d", "--delete"]),
            (10, "remote", &["add", "set-url", "remove", "rm", "rename"]),
            (11, "reflog", &["expire", "delete"]),
        ] {
            if rank < first
                && words(fragment, verb).any(|end| {
                    after_space(&full[end..])
                        .is_some_and(|s| values.iter().any(|word| starts_word_ending(s, word)))
                })
            {
                first = rank;
            }
        }
        if suffix("gc").is_some_and(|s| s.contains("--prune")) {
            first = first.min(12);
        }
    }
    (GIT_REASONS.get(first).copied(), push)
}

fn rm_root(mut s: &str) -> bool {
    let mut saw_flag = false;
    while let Some(arg) = after_space(s) {
        if let Some(letters) = arg.strip_prefix('-') {
            let len = letters.bytes().take_while(u8::is_ascii_alphabetic).count();
            if !letters[..len].contains(['r', 'R', 'f']) {
                return false;
            }
            saw_flag = true;
            s = &letters[len..];
        } else {
            return saw_flag
                && ["/", "~", "$HOME", "${HOME}"].iter().any(|root| {
                    arg.strip_prefix(root).is_some_and(|rest| {
                        rest.is_empty()
                            || rest.starts_with(is_js_space)
                            || rest.starts_with("/*")
                            || rest
                                .strip_prefix('/')
                                .is_some_and(|s| s.starts_with(is_js_space))
                    })
                });
        }
    }
    false
}

pub(super) fn scan(text: &str, scope: &Scope) -> Option<&'static str> {
    let (git, push) = git_phrases(text);
    if git.is_some() {
        return git;
    }
    if words(text, "gh").any(|i| {
        after_space(&text[i..])
            .and_then(|s| s.strip_prefix("repo"))
            .and_then(after_space)
            .is_some_and(|s| starts_word_ending(s, "delete"))
    }) {
        return Some("gh repo delete is never allowed");
    }
    if words(text, "rm").any(|i| rm_root(&text[i..])) {
        return Some("recursive deletes outside the worktree are never allowed");
    }
    for line in text.split('\n') {
        let after = [
            "shutil.rmtree",
            "fs.rmSync",
            "fs.rm",
            "rimraf",
            "os.removedirs",
        ]
        .iter()
        .filter_map(|name| words(line, name).next())
        .min();
        if after.is_some_and(|end| {
            line.as_bytes()[end..].windows(2).any(|pair| {
                matches!(pair[0], b'\'' | b'"' | b'`') && matches!(pair[1], b'/' | b'~')
            })
        }) {
            return Some("deleting outside the worktree is never allowed");
        }
    }
    if !scope.release_scope && push {
        return Some(if scope.child {
            "a child session never pushes"
        } else {
            "pushing is done by the runtime after a green cycle, never by you"
        });
    }
    None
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
