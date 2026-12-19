//! Text with tokens, keys, credentialed URLs and `password=`-style assignments masked, nothing else touched: Orca's
//! `redactSecretLike` (stablyai/orca `d75eb51c`, MIT: `src/shared/crash-reporting/crash-report-redaction.ts`), ported
//! as a scanner because the core links no regex engine. Used where a bot's memory lines are kept (`journal/items/
//! memory.rs`) and where a tidy-up decides a line is too secret-looking to move (`work/bot_memory.rs`).

pub const REDACTED_SECRET: &str = "[redacted-secret]";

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

/// Where the run of `class` characters from `start` on ends.
fn run_end(chars: &[char], start: usize, class: impl Fn(char) -> bool) -> usize {
    let mut end = start;
    while end < chars.len() && class(chars[end]) {
        end += 1;
    }
    end
}

/// `user:password@` of a URL becomes `[redacted-credential]@` (Orca's `CREDENTIAL_URL_PATTERN`), and so does the
/// `:password@` of one with no user name (`redis://:pass@host`).
fn credential_urls(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let part = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '%' | '+' | '-');
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    // Where the name run and the password run under way end: every start inside one shares its end, so each run is
    // read once however many starts it holds.
    let (mut name_end, mut pass_end) = (0, 0);
    while at < chars.len() {
        // A match starts at a word boundary with `user:pass@` and a host after it, or right after `://` with
        // `:pass@`.
        let named = part(chars[at]) && (at == 0 || !word(chars[at - 1])) && word(chars[at]);
        let unnamed = chars[at] == ':' && at >= 2 && chars[at - 1] == '/' && chars[at - 2] == '/';
        if named || unnamed {
            let mut i = at;
            if named {
                if name_end <= at {
                    name_end = run_end(&chars, at, part);
                }
                i = name_end;
            }
            if i < chars.len() && chars[i] == ':' {
                // The password is everything up to the `@` (`!`, `#`, `$`… included), never a space or a path.
                if pass_end < i + 1 {
                    pass_end = run_end(&chars, i + 1, |c| {
                        !c.is_whitespace() && !matches!(c, '@' | '/')
                    });
                }
                let j = pass_end;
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

/// Whether `key` (ASCII) is a keyword, or `<prefix>_<keyword>` with a plain prefix. Reads the keyword's length and the
/// prefix up to its first `-`, never more.
fn secret_key(key: &[char]) -> bool {
    KEYWORDS.iter().any(|keyword| {
        key.len().checked_sub(keyword.len()).is_some_and(|at| {
            let (prefix, tail) = key.split_at(at);
            tail.iter()
                .zip(keyword.chars())
                .all(|(c, k)| c.to_ascii_lowercase() == k)
                && (prefix.is_empty()
                    || (prefix.ends_with(&['_']) && prefix.iter().all(|c| word(*c))))
        })
    })
}

/// `<key> = <value>` with a secret-looking key becomes `<key>=[redacted]` (Orca's `SECRET_ASSIGNMENT_PATTERN`).
fn assignments(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    // Where the run of word characters and `-` under way ends: every start inside it shares its end.
    let mut end = 0;
    while at < chars.len() {
        if word(chars[at]) && (at == 0 || !word(chars[at - 1])) {
            if end <= at {
                end = run_end(&chars, at, |c| word(c) || c == '-');
            }
            // A quote, white space, `:` or `=` must follow the key, and none of them is in the run, so only the
            // whole rest of the run can be one.
            if secret_key(&chars[at..end])
                && let Some(value) = value_start(&chars, end)
            {
                let value_end = value_end(&chars, value);
                if value_end > value {
                    out.extend(&chars[at..end]);
                    out.push_str("=[redacted]");
                    at = value_end;
                    continue;
                }
            }
        }
        out.push(chars[at]);
        at += 1;
    }
    out
}

/// Where the value of a key that ends at `end` starts: after its closing quote (`"`, `'`, `\"`), if any, and the `:`
/// or `=`, white space around it skipped.
fn value_start(chars: &[char], end: usize) -> Option<usize> {
    let mut i = end;
    if chars.get(i) == Some(&'\\') && matches!(chars.get(i + 1), Some('"' | '\'')) {
        i += 2;
    } else if matches!(chars.get(i), Some('"' | '\'')) {
        i += 1;
    }
    i = run_end(chars, i, char::is_whitespace);
    matches!(chars.get(i), Some(':' | '=')).then(|| run_end(chars, i + 1, char::is_whitespace))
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

/// Where `needle` first starts at or after `from`.
fn find(chars: &[char], from: usize, needle: &str) -> Option<usize> {
    let needle: Vec<char> = needle.chars().collect();
    chars[from..]
        .windows(needle.len())
        .position(|window| window == needle)
        .map(|i| from + i)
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
            // Searched in place: a copy of the rest for every BEGIN would make many of them quadratic.
            let label = |from: usize, to: usize| chars[from..to].iter().collect::<String>();
            if let Some(head) = find(&chars, at + 11, "-----")
                && label(at + 11, head).trim_end().ends_with("PRIVATE KEY")
            {
                at = find(&chars, head + 5, "-----END ")
                    .and_then(|foot| {
                        find(&chars, foot + 9, "-----")
                            .filter(|close| label(foot + 9, *close).ends_with("PRIVATE KEY"))
                    })
                    .map_or(chars.len(), |close| close + 5);
                out.push_str(REDACTED_SECRET);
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
    mod before {
        include!("redact/tests/before.rs");
    }

    use super::secret_like;

    /// One unit each, repeated into a long text of many starts, where a pass that reads on from each is quadratic.
    const LONG_SHAPES: &[&str] = &[
        "a1B2c3D4",
        "a-",
        "a_-",
        "a.",
        "a:",
        "//:a",
        "-----BEGIN x",
        "token-",
        "my_token-",
        "token  ",
        "token=\\\"a' ",
        "token=\"a\n",
        "sk-a ",
        "bearer ",
    ];

    /// `cargo test -p momo-base --lib redact::tests::cost -- --ignored --nocapture`.
    #[test]
    #[ignore = "a measurement, not a check"]
    fn cost() {
        for unit in LONG_SHAPES {
            for size in [128 * 1024, 256 * 1024] {
                let text = unit.repeat(size / unit.len());
                let started = std::time::Instant::now();
                let out = secret_like(&text).len();
                let ms = started.elapsed().as_secs_f64() * 1e3;
                println!("{unit:?} {size}: {ms:.1} ms, {out} out");
            }
        }
    }

    /// The quadratic shapes among them took 7 s or more each at this size and take about 0.1 s now; the ceiling is far
    /// above that, so a busy machine does not fail it.
    #[test]
    fn a_long_run_is_read_once() {
        for unit in LONG_SHAPES {
            let text = unit.repeat(128 * 1024 / unit.len());
            let started = std::time::Instant::now();
            secret_like(&text);
            let took = started.elapsed();
            assert!(took.as_secs() < 5, "{unit:?}: {took:?}");
        }
        let run = "a1B2c3D4".repeat(16 * 1024);
        assert_eq!(secret_like(&run), run);
        assert_eq!(
            secret_like(&format!("{run}_token=x {run}token=x")),
            format!("{run}_token=[redacted] {run}token=x")
        );
    }

    fn same_as_before(text: &str) {
        assert_eq!(secret_like(text), before::secret_like(text), "{text:?}");
    }

    /// Every keyword in every place a key can stand, then every way a key can be closed and given a value.
    #[test]
    fn every_key_and_value_reads_as_before() {
        let keys = super::KEYWORDS.iter().flat_map(|keyword| {
            [
                "", "my_", "MY_", "_", "a-", "a_-", "a-b_", "my", "1_", "é", "é_", "-", ".",
            ]
            .iter()
            .flat_map(move |before| {
                ["", "s", "_", "-", "-a"]
                    .iter()
                    .map(move |after| format!("{before}{keyword}{after}"))
            })
        });
        for key in keys {
            for text in [
                format!("{key}=v"),
                format!("x {} : \"v w\" y", key.to_uppercase()),
            ] {
                same_as_before(&text);
            }
        }
        for key in ["token", "a-access-token", "DB_Password", "tokens"] {
            for close in ["", "\"", "'", "\\\"", "\\'", "\\", "\"\"", "`"] {
                for sign in ["=", ":", " = ", "\n:\u{a0}", "\t=\r\n", "==", "", " ", "=>"] {
                    for value in [
                        "",
                        "v",
                        "\"v w\" x",
                        "'v w' x",
                        "\"v w",
                        "'v\nw' x",
                        "\"v\\\"w\" x",
                        "\\\"v w\\\" x",
                        "\\\"v w",
                        "&x",
                        "v&x=y",
                        "v,w",
                        "v;w",
                        "é\u{3000}w",
                        "\"v\\",
                    ] {
                        same_as_before(&format!("{key}{close}{sign}{value}"));
                    }
                }
            }
        }
    }

    /// Short texts put together from the pieces the passes look for (a fixed seed: the same texts every run).
    #[test]
    fn mixed_texts_read_as_before() {
        const PIECES: &[&str] = &[
            "token",
            "Secret",
            "api-key",
            "ACCESS_TOKEN",
            "password",
            "a",
            "Z9",
            "_",
            "-",
            "--",
            ".",
            "/",
            "://",
            ":",
            "=",
            "@",
            "&",
            ",",
            ";",
            " ",
            "  ",
            "\n",
            "\r\n",
            "\t",
            "\"",
            "'",
            "\\",
            "\\\"",
            "%",
            "+",
            "~",
            "é",
            "한글",
            "😀",
            "\u{a0}",
            "\u{130}",
            "https://bob:pa55@host",
            "redis://:p@h",
            "ghp_",
            "github_pat_",
            "glpat-",
            "sk-",
            "xoxb-",
            "AKIA",
            "ABCDEFGHIJKLMNOP",
            "Bearer ",
            "bearer\u{3000}",
            "abcdefghij0123456789",
            "-----BEGIN ",
            "-----END ",
            "PRIVATE KEY",
            "RSA PRIVATE KEY ",
            "-----",
            "-----BEGIN PRIVATE KEY-----",
            "-----END PRIVATE KEY-----",
        ];
        let mut seed = 0x2545_f491_4f6c_dd1d_u64;
        let mut next = |below: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            usize::try_from(seed % below as u64).expect("below a usize")
        };
        let mut masked = 0;
        for _ in 0..20_000 {
            let text: String = (0..=next(12)).map(|_| PIECES[next(PIECES.len())]).collect();
            same_as_before(&text);
            masked += usize::from(secret_like(&text) != text);
        }
        assert!(masked > 2_000, "only {masked} of the texts held a secret");
    }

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
            same_as_before(line);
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
