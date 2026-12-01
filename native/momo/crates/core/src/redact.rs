//! Text with tokens, keys, credentialed URLs and `password=`-style assignments masked, nothing else touched: Orca's
//! `redactSecretLike` (stablyai/orca `d75eb51c`, MIT: `src/shared/crash-reporting/crash-report-redaction.ts`), ported
//! as a scanner because the core links no regex engine. Used where a bot's memory lines are kept (`journal/items/
//! memory.rs`) and where a tidy-up decides a line is too secret-looking to move (`work/bot_memory.rs`).

pub(crate) const REDACTED_SECRET: &str = "[redacted-secret]";

fn word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// The keywords of Orca's `SECRET_KEY`, each `[_-]?` spelled out.
const KEYWORDS: &[&str] = &[
    "token",
    "accesstoken",
    "access_token",
    "access-token",
    "refreshtoken",
    "refresh_token",
    "refresh-token",
    "apikey",
    "api_key",
    "api-key",
    "clientsecret",
    "client_secret",
    "client-secret",
    "secret",
    "password",
    "accountkey",
    "account_key",
    "account-key",
    "accesskey",
    "access_key",
    "access-key",
    "privatekey",
    "private_key",
    "private-key",
];

/// `user:password@` of a URL becomes `[redacted-credential]@` (Orca's `CREDENTIAL_URL_PATTERN`), and so does the
/// `:password@` of one with no user name (`redis://:pass@host`).
fn credential_urls(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let part = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '%' | '+' | '-');
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while at < chars.len() {
        // A match starts at a word boundary with `user:pass@` and a host after it, or right after `://` with
        // `:pass@`.
        let named = part(chars[at]) && (at == 0 || !word(chars[at - 1])) && word(chars[at]);
        let unnamed = chars[at] == ':' && at >= 2 && chars[at - 1] == '/' && chars[at - 2] == '/';
        if named || unnamed {
            let mut i = at;
            while named && i < chars.len() && part(chars[i]) {
                i += 1;
            }
            if i < chars.len() && chars[i] == ':' {
                // The password is everything up to the `@` (`!`, `#`, `$`… included), never a space or a path.
                let mut j = i + 1;
                while j < chars.len() && !chars[j].is_whitespace() && !matches!(chars[j], '@' | '/')
                {
                    j += 1;
                }
                if j > i + 1
                    && j < chars.len()
                    && chars[j] == '@'
                    && chars
                        .get(j + 1)
                        .is_some_and(|c| *c != '/' && !c.is_whitespace())
                {
                    out.push_str("[redacted-credential]@");
                    at = j + 1;
                    continue;
                }
            }
        }
        out.push(chars[at]);
        at += 1;
    }
    out
}

/// `<key> = <value>` with a secret-looking key becomes `<key>=[redacted]` (Orca's `SECRET_ASSIGNMENT_PATTERN`).
fn assignments(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    'scan: while at < chars.len() {
        if word(chars[at]) && (at == 0 || !word(chars[at - 1])) {
            let mut end = at;
            while end < chars.len() && (word(chars[end]) || chars[end] == '-') {
                end += 1;
            }
            // The key: a run that is a keyword, or `<prefix>_<keyword>` with a plain prefix; a shorter run when a
            // `-` ends the key early (a quote, `:` or `=` must follow it).
            for stop in (at + 1..=end).rev() {
                let run: String = chars[at..stop].iter().collect();
                let lower = run.to_ascii_lowercase();
                let keyed = KEYWORDS.iter().any(|keyword| {
                    lower.ends_with(keyword) && {
                        let prefix = &lower[..lower.len() - keyword.len()];
                        prefix.is_empty()
                            || (prefix.ends_with('_')
                                && prefix
                                    .chars()
                                    .all(|c| c.is_ascii_alphanumeric() || c == '_'))
                    }
                });
                if !keyed {
                    continue;
                }
                let mut i = stop;
                if chars.get(i) == Some(&'\\') && matches!(chars.get(i + 1), Some('"' | '\'')) {
                    i += 2;
                } else if matches!(chars.get(i), Some('"' | '\'')) {
                    i += 1;
                }
                while chars.get(i).is_some_and(|c| c.is_whitespace()) {
                    i += 1;
                }
                if !matches!(chars.get(i), Some(':' | '=')) {
                    continue;
                }
                i += 1;
                while chars.get(i).is_some_and(|c| c.is_whitespace()) {
                    i += 1;
                }
                let value_end = value_end(&chars, i);
                if value_end > i {
                    out.push_str(&run);
                    out.push_str("=[redacted]");
                    at = value_end;
                    continue 'scan;
                }
            }
        }
        out.push(chars[at]);
        at += 1;
    }
    out
}

/// Where a secret's value starting at `start` ends: a `\"…\"`, `"…"` or `'…'` string, else up to `&`, white space,
/// `,` or `;`.
fn value_end(chars: &[char], start: usize) -> usize {
    let closing = |quote: &[char], from: usize| -> Option<usize> {
        (from..chars.len()).find(|&i| chars[i..].starts_with(quote))
    };
    match (chars.get(start), chars.get(start + 1)) {
        (Some('\\'), Some('"')) => {
            if let Some(close) = closing(&['\\', '"'], start + 2) {
                return close + 2;
            }
        }
        (Some(quote @ ('"' | '\'')), _) => {
            let mut i = start + 1;
            while i < chars.len() && chars[i] != *quote && chars[i] != '\n' && chars[i] != '\r' {
                if *quote == '"' && chars[i] == '\\' {
                    i += 1;
                }
                i += 1;
            }
            if i < chars.len() && chars[i] == *quote {
                return i + 1;
            }
        }
        _ => {}
    }
    let mut i = start;
    while i < chars.len() && !matches!(chars[i], '&' | ',' | ';') && !chars[i].is_whitespace() {
        i += 1;
    }
    i
}

/// A token shape: prefix length, body class, minimum body length, needs a word boundary after.
type Shape = (usize, fn(char) -> bool, usize, bool);

/// Orca's `SECRET_PATTERNS`: one token shape each.
fn tokens(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let token = |c: char| word(c) || c == '-';
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while at < chars.len() {
        let rest: String = chars[at..chars.len().min(at + 40)].iter().collect();
        let boundary = at == 0 || !word(chars[at - 1]);
        let shape: Option<Shape> = if !boundary {
            None
        } else if rest.len() > 4
            && rest.starts_with("gh")
            && matches!(rest.as_bytes()[2], b'p' | b'o' | b'u' | b's' | b'r')
            && rest.as_bytes()[3] == b'_'
        {
            Some((4, word, 20, true))
        } else if rest.starts_with("github_pat_") {
            Some((11, word, 20, true))
        } else if rest.starts_with("glpat-") {
            Some((6, token, 20, true))
        } else if rest.starts_with("sk-") {
            Some((3, token, 20, true))
        } else if rest.len() > 5
            && rest.starts_with("xox")
            && matches!(rest.as_bytes()[3], b'b' | b'a' | b'p' | b'r' | b's')
            && rest.as_bytes()[4] == b'-'
        {
            Some((
                5,
                |c: char| c.is_ascii_alphanumeric() || c == '-',
                10,
                false,
            ))
        } else if rest.starts_with("AKIA") {
            Some((
                4,
                |c: char| c.is_ascii_digit() || c.is_ascii_uppercase(),
                16,
                true,
            ))
        } else {
            None
        };
        if let Some((prefix, class, min, bounded)) = shape {
            let mut end = at + prefix;
            while end < chars.len() && class(chars[end]) {
                end += 1;
            }
            // AKIA takes exactly 16.
            if rest.starts_with("AKIA") && end - (at + prefix) > 16 {
                end = at + prefix + 16;
            }
            let bounded_ok = !bounded || end == chars.len() || !word(chars[end]);
            if end - (at + prefix) >= min && bounded_ok {
                out.push_str(REDACTED_SECRET);
                at = end;
                continue;
            }
        }
        // `Bearer <20+ of [A-Za-z0-9._~+/-]>`, any case.
        if boundary && rest.to_ascii_lowercase().starts_with("bearer") {
            let mut i = at + 6;
            let spaced = i < chars.len() && chars[i].is_whitespace();
            while i < chars.len() && chars[i].is_whitespace() {
                i += 1;
            }
            let start = i;
            while i < chars.len()
                && (chars[i].is_ascii_alphanumeric()
                    || matches!(chars[i], '.' | '_' | '~' | '+' | '/' | '-'))
            {
                i += 1;
            }
            if spaced && i - start >= 20 {
                out.push_str(REDACTED_SECRET);
                at = i;
                continue;
            }
        }
        // A PEM private key, to its end line (or the text's end).
        if rest.starts_with("-----BEGIN ") {
            let tail: String = chars[at..].iter().collect();
            if let Some(head_end) = tail.find("-----").and_then(|_| tail[11..].find("-----"))
                && tail[11..11 + head_end].trim_end().ends_with("PRIVATE KEY")
            {
                let body = &tail[11 + head_end + 5..];
                let end = body
                    .find("-----END ")
                    .and_then(|i| {
                        let after = &body[i + 9..];
                        after
                            .find("-----")
                            .filter(|j| after[..*j].ends_with("PRIVATE KEY"))
                            .map(|j| i + 9 + j + 5)
                    })
                    .unwrap_or(body.len());
                out.push_str(REDACTED_SECRET);
                at += tail[..11 + head_end + 5 + end].chars().count();
                continue;
            }
        }
        out.push(chars[at]);
        at += 1;
    }
    out
}

/// `text` with tokens, keys, credentialed URLs and secret-looking assignments masked.
pub fn secret_like(text: &str) -> String {
    tokens(&assignments(&credential_urls(text)))
}

/// A line of a PEM key's body or of another long base64 run: 40 or more of `A-Z a-z 0-9 + / =` and nothing else
/// (after a list marker).
fn base64_body(line: &str) -> bool {
    let body = line.trim().trim_start_matches(['-', '*', '+']).trim();
    body.chars().count() >= 40
        && body
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '='))
}

/// `lines` (consecutive lines of a file, as a change lists them) with each masked as [`secret_like`] does, and a PEM
/// private key that spans lines masked whole: its BEGIN line, every line after it to its END line, and the END line.
/// A body line seen without its BEGIN (a change inside a key) is masked as a long base64 run.
pub fn secret_lines(lines: &[String]) -> Vec<String> {
    let mut in_key = false;
    lines
        .iter()
        .map(|line| {
            let begins = line.contains("-----BEGIN ") && line.contains("PRIVATE KEY");
            let ends = line.contains("-----END ") && line.contains("PRIVATE KEY");
            if begins && !ends {
                in_key = true;
                return REDACTED_SECRET.to_owned();
            }
            if in_key {
                if ends {
                    in_key = false;
                }
                return REDACTED_SECRET.to_owned();
            }
            if ends || base64_body(line) {
                return REDACTED_SECRET.to_owned();
            }
            secret_like(line)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::secret_like;

    #[test]
    fn what_orcas_patterns_mask_and_what_they_leave() {
        for (line, masked) in [
            ("- password=hunter2", "- password=[redacted]"),
            (
                "- db \"password\": \"s3cr3t pass\" here",
                "- db \"password=[redacted] here",
            ),
            ("- token: 'abc def'", "- token=[redacted]"),
            ("- NOTION_TOKEN=ntn_123456", "- NOTION_TOKEN=[redacted]"),
            ("- api-key = xyz;rest", "- api-key=[redacted];rest"),
            (
                "- clone https://bob:pa55@git.example.com/r",
                "- clone https://[redacted-credential]@git.example.com/r",
            ),
            // Re-review W1-3: a password with no user name.
            (
                "- cache redis://:SampleOnly!@cache.example",
                "- cache redis://[redacted-credential]@cache.example",
            ),
            (
                "- use ghp_abcdefghijklmnopqrstuvwxyz12",
                "- use [redacted-secret]",
            ),
            (
                "- key sk-proj-abcdefghijklmnopqrstu",
                "- key [redacted-secret]",
            ),
            ("- slack xoxb-1234567890-abc", "- slack [redacted-secret]"),
            ("- aws AKIAABCDEFGHIJKLMNOP", "- aws [redacted-secret]"),
            ("- Bearer abcdefghijklmnopqrstuvwxyz", "- [redacted-secret]"),
            (
                "-----BEGIN RSA PRIVATE KEY-----\nMIIE\n-----END RSA PRIVATE KEY----- after",
                "[redacted-secret] after",
            ),
        ] {
            assert_eq!(secret_like(line), masked, "{line}");
        }
        for plain in [
            "- The owner likes tea",
            "- tokens are counted per turn",
            "- the password reset page is /reset",
            "- mail bob@example.com",
            "- sk-short",
            "- see https://example.com/:path@x is no credential",
        ] {
            assert_eq!(secret_like(plain), plain);
        }
    }
}
