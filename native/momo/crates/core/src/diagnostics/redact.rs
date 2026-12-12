//! In-process counterpart of the bridge's `redactDiagnosticsText`. The bridge
//! must sanitize its own ZIP before passing it to the core, and the core must
//! never pass its own raw logs or memory conclusions to another process.
//! Both implementations run the fixtures in diagnostic_bundle/redact-cases.json.
use regex::{Captures, Regex};
use serde_json::Value;
use std::borrow::Cow;
use std::sync::LazyLock;

macro_rules! re {
    ($pattern:literal) => {{
        static RE: LazyLock<Regex> =
            LazyLock::new(|| Regex::new($pattern).expect("diagnostic redaction pattern"));
        &*RE
    }};
}

fn word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

// Rust regex has no lookaround. Check the surrounding bytes without consuming
// delimiters shared by adjacent addresses or credentials.
fn bounded<'a>(
    source: &'a str,
    pattern: &Regex,
    left: &str,
    right: &str,
    mask: impl Fn(&str) -> Option<&'static str>,
) -> Cow<'a, str> {
    pattern.replace_all(source, |caps: &Captures<'_>| {
        let m = caps.get(0).expect("match");
        let before = source[..m.start()].chars().next_back();
        let after = &source[m.end()..];
        let matched = &source[m.start()..m.end()];
        if before.is_some_and(|c| word(c) || left.contains(c))
            || after.starts_with(|c| word(c) || right.contains(c))
            || (left == "."
                && after
                    .strip_prefix('.')
                    .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit())))
        {
            matched
        } else {
            mask(matched).unwrap_or(matched)
        }
    })
}

fn inert(raw: &str) -> bool {
    let value = raw.strip_prefix('\\').unwrap_or(raw);
    let value = value.strip_prefix(['"', '\'']).unwrap_or(value);
    let value = value.strip_suffix(['"', '\'']).unwrap_or(value);
    value.is_empty()
        || value.starts_with('<')
        || value.bytes().all(|b| b.is_ascii_digit())
        || ["true", "false", "null", "undefined", "none"]
            .iter()
            .any(|s| value.eq_ignore_ascii_case(s))
}

fn pem() -> &'static Regex {
    re!(r"(?s)-----BEGIN [A-Z ]+-----.*?(?:-----END [A-Z ]+-----|\z)")
}

fn credentials(text: &str) -> String {
    let text = re!(r"//[^\s/:@]+:[^\s/@]+@").replace_all(text, "//<secret>@");
    let text = pem().replace_all(&text, "<secret>");
    let text = re!(r"(?-u)\beyJ[A-Za-z0-9_-]{5,}\.[A-Za-z0-9_-]{5,}\.[A-Za-z0-9_-]*")
        .replace_all(&text, "<token>");
    let text=re!(r"(?-u)\b(?:gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|sk-[A-Za-z0-9_-]{16,}|xox[abposr]-[A-Za-z0-9-]{10,}|AKIA[0-9A-Z]{16}\b|AIza[0-9A-Za-z_-]{35})").replace_all(&text,"<token>");
    let text = re!(r"(?i)(?-u:\b)(Bearer\s+)[a-z0-9._~+/=-]{8,}").replace_all(&text, "${1}<token>");
    // token(?!s\b) in the bridge: keep "tokens" (a count), while "token",
    // "authTokenId" and "tokens_for_api" still name credentials.
    let fields = re!(
        r#"(?i)(\\?["']?(?-u:\b)[a-z0-9_.-]*(?:api[_-]?key|access[_-]?key|private[_-]?key|client[_-]?secret|secret|token(?:(?-u:\b)|[a-rt-z0-9_]|s[a-z0-9_])|passw(?:or)?d|passwd|pwd|credentials?|authorization|cookie)[a-z0-9_.-]*\\?["']?[ \t]*[:=][ \t]*)("[^"\n]*"|'[^'\n]*'|\\?"?[^\s"'\\,;&}]+)"#
    );
    let text = fields.replace_all(&text, |caps: &Captures<'_>| {
        if inert(&caps[2]) {
            caps[0].to_owned()
        } else {
            format!("{}<secret>", &caps[1])
        }
    });
    let text = bounded(&text, re!(r"[0-9a-fA-F]{32,}"), "-", "-", |_| {
        Some("<token>")
    });
    bounded(&text, re!(r"[A-Za-z0-9_+=-]{32,}"), "+=-", "+=-", |run| {
        (run.bytes().any(|b| b.is_ascii_lowercase())
            && run.bytes().any(|b| b.is_ascii_uppercase())
            && run.bytes().any(|b| b.is_ascii_digit()))
        .then_some("<token>")
    })
    .into_owned()
}

fn address(ip: &str) -> Option<&'static str> {
    let mut octets = ip.split('.').map(|s| s.parse::<u8>().ok());
    let (a, b) = (octets.next()??, octets.next()??);
    octets.next()??;
    octets.next()??;
    match (a, b) {
        (100, 64..=127) => Some("<tailnet-ip>"),
        (10, _) | (172, 16..=31) | (192, 168) => Some("<lan-ip>"),
        _ => None,
    }
}

fn homes(text: &str) -> String {
    // Only consume spaces in a Windows account name when the multiword
    // component ends at a directory separator. Preserve that separator.
    let windows = re!(
        r#"(?-u:\b)[A-Za-z]:(?:\\{1,2}|/)Users(?:\\{1,2}|/)([^\\/\s"'<>|:*?]+)(?:(?: [^\\/\s"'<>|:*?]+){0,2}([\\/]))?"#
    );
    let text = windows.replace_all(text, |caps: &Captures<'_>| {
        if re!(r"^(?:Public|Default|Shared)(?-u:\b)").is_match(&caps[1]) {
            caps[0].to_owned()
        } else {
            format!("~{}", caps.get(2).map_or("", |m| m.as_str()))
        }
    });
    let posix = re!(r#"/(?:Users|home)/([^/\s"'<>|:\\]+)"#);
    posix
        .replace_all(&text, |caps: &Captures<'_>| {
            let at = caps.get(0).expect("match").start();
            if text[..at].ends_with(|c| word(c) || ".~-".contains(c))
                || re!(r"^(?:Shared|Guest)(?-u:\b)").is_match(&caps[1])
            {
                caps[0].to_owned()
            } else {
                "~".to_owned()
            }
        })
        .into_owned()
}

pub(super) fn text(source: &str) -> String {
    let text = credentials(source);
    let email = re!(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}");
    let text = email.replace_all(&text, |caps: &Captures<'_>| {
        if caps[0].starts_with("git@") {
            caps[0].to_owned()
        } else {
            "<email>".to_owned()
        }
    });
    let text =
        re!(r"(?i-u)\b[a-z0-9-]+(?:\.[a-z0-9-]+)*\.ts\.net\b").replace_all(&text, "<tailnet-host>");
    let text = bounded(
        &text,
        re!(r"[0-9]{1,3}(?:\.[0-9]{1,3}){3}"),
        ".",
        "",
        address,
    );
    let text = bounded(
        &text,
        re!(r"(?i-u)f[cd][0-9a-f]{2}(?::[0-9a-f]{0,4}){2,7}"),
        ":",
        ":",
        |ip| {
            Some(
                if ip
                    .get(..14)
                    .is_some_and(|prefix| prefix.eq_ignore_ascii_case("fd7a:115c:a1e0"))
                {
                    "<tailnet-ip>"
                } else {
                    "<lan-ip>"
                },
            )
        },
    );
    let text = bounded(
        &text,
        re!(r"(?i-u)fe80(?::[0-9a-f]{0,4}){1,7}(?:%[\w.-]+)?"),
        ":",
        ":",
        |_| Some("<lan-ip>"),
    );
    homes(&text)
}

fn log_line(raw: &str) -> String {
    const MAX: usize = 3000;
    let clean = text(raw);
    let mut units = 0;
    for (at, c) in clean.char_indices() {
        if units + c.len_utf16() > MAX {
            let split = if units < MAX { "�" } else { "" };
            return format!("{}{split}…", &clean[..at]);
        }
        units += c.len_utf16();
    }
    clean
}

pub(super) fn report(lines: &[Value]) -> String {
    // Mask a key split across log records before clipping any one of them.
    // Redacting the first record alone consumes its BEGIN marker, so a final
    // pass over the joined report would otherwise expose the following body.
    let end = re!(r"-----END [A-Z ]+-----");
    let mut in_key = false;
    let mut records = Vec::with_capacity(lines.len());
    for line in lines {
        let mut raw = line
            .as_str()
            .or_else(|| line["log"].as_str())
            .unwrap_or_default();
        if in_key {
            let Some(marker) = end.find(raw) else {
                continue;
            };
            raw = &raw[marker.end()..];
            in_key = false;
            if raw.is_empty() {
                continue;
            }
        }
        if raw.contains("-----BEGIN ") {
            in_key = pem()
                .find_iter(raw)
                .last()
                .is_some_and(|key| !end.is_match(key.as_str()));
        }
        records.push(if line.is_string() {
            pem().replace_all(raw, "<secret>").into_owned()
        } else {
            log_line(raw)
        });
    }
    text(&records.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn matches_the_bridge_redactor_for_reports_and_memory() {
        let cases: Vec<[String; 2]> =
            serde_json::from_str(include_str!("../diagnostic_bundle/redact-cases.json")).unwrap();
        for [input, expected] in cases {
            assert_eq!(text(&input), expected, "{input}");
        }
    }

    #[test]
    fn redacts_before_clipping_and_catches_multiline_secrets() {
        let token = format!("ghp_{}", "a1B2".repeat(9));
        let line = format!("{}{token}{}", "x ".repeat(1495), "word ".repeat(20));
        let output = report(&[
            json!("Header"),
            json!({"log":line}),
            json!("-----BEGIN PRIVATE KEY-----"),
            json!({"log":"hidden"}),
            json!("-----END PRIVATE KEY-----"),
        ]);
        assert!(output.starts_with("Header\n"));
        assert!(output.ends_with("…\n<secret>"));
        assert!(!output.contains("ghp_"));
        assert!(!output.contains("hidden"));
        assert!(output.contains("<token>"));
        assert_eq!(
            log_line(&format!("{}😀", " ".repeat(2999))),
            format!("{}�…", " ".repeat(2999))
        );
    }

    #[test]
    fn split_keys_are_masked_even_if_the_first_record_is_clipped_or_the_end_is_missing() {
        let output = report(&[
            json!({"log":format!("{}-----BEGIN PRIVATE KEY-----", " ".repeat(3100))}),
            json!({"log":"first body"}),
            json!({"log":"-----END PRIVATE KEY----- public -----BEGIN PRIVATE KEY-----"}),
            json!({"log":"second body"}),
        ]);
        assert!(output.ends_with("…\n public <secret>"));
        assert!(!output.contains("body"));
    }

    #[tokio::test]
    async fn keeps_conclusions_in_the_same_order() {
        let texts = super::super::redact(&["/Users/example/project", "", "password=private"])
            .await
            .unwrap();
        assert_eq!(texts, ["~/project", "", "password=<secret>"]);
    }
}
