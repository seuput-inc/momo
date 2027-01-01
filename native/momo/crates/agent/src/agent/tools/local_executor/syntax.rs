//! Advisory, deterministic checks. No shell, project plugins or source execution.
use regex::Regex;
use std::{path::Path, sync::LazyLock};

pub(super) fn diagnostic(path: &Path, source: &str) -> Option<String> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    if source.len() > 256 * 1024 {
        return None;
    }
    let problem = match ext.as_str() {
        "json" => serde_json::from_str::<serde_json::Value>(source)
            .err()?
            .to_string(),
        "yaml" | "yml" => {
            // Avoid passing excessively nested input to the recursive editor.
            if source.len() > 32768
                || source.lines().any(|s| s.len() - s.trim_start().len() > 64)
                || source.matches(['[', '{']).count() > 64
                || source.matches("- ").count() > 128
            {
                return None;
            }
            std::panic::catch_unwind(|| crate::yaml::parse(source).map(|_| ()))
                .ok()?
                .err()?
        }
        "toml" => toml_problem(source)?,
        "js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "mts" | "cts" | "rs" | "py" | "pyi" => {
            delimiters(&ext, source)?
        }
        _ => return None,
    };
    Some(format!(
        "\n{ext} syntax warning: {}",
        &problem[..problem.floor_char_boundary(320)]
    ))
}

// Return the byte length of a Rust token that can contain delimiters.
// Single-byte punctuation and ordinary identifiers need no allocation.
fn rust_token(bytes: &[u8]) -> usize {
    match bytes {
        [b'/', b'/', ..] => bytes
            .iter()
            .position(|&b| b == b'\n')
            .unwrap_or(bytes.len()),
        [b'/', b'*', ..] => {
            let (mut pos, mut depth) = (2, 1);
            while pos < bytes.len() && depth > 0 {
                match &bytes[pos..] {
                    [b'/', b'*', ..] => {
                        depth += 1;
                        pos += 2;
                    }
                    [b'*', b'/', ..] => {
                        depth -= 1;
                        pos += 2;
                    }
                    _ => pos += 1,
                }
            }
            pos
        }
        [b'r', tail @ ..] => {
            // Also handles br and cr after consuming the prefix.
            let hashes = tail.iter().take_while(|&&b| b == b'#').count();
            if tail.get(hashes) != Some(&b'"') {
                return 1;
            }
            let mut pos = hashes + 2;
            while pos < bytes.len() {
                pos += 1;
                if bytes[pos - 1] == b'"' && bytes[pos..].starts_with(&tail[..hashes]) {
                    return pos + hashes;
                }
            }
            pos
        }
        [b'\'', next, ..] if *next != b'\\' => {
            // Exactly one UTF-8 scalar followed by a quote is a character.
            // Otherwise leave the lifetime or loop label in the token stream.
            let end = 2 + bytes[2..].iter().take_while(|&&b| b & 0xc0 == 0x80).count();
            if bytes.get(end) == Some(&b'\'') {
                end + 1
            } else {
                1
            }
        }
        [quote @ (b'"' | b'\''), ..] => {
            // Includes byte and C strings, byte chars and escaped chars.
            let mut pos = 1;
            while pos < bytes.len() {
                let b = bytes[pos];
                pos += 1;
                if b == *quote {
                    break;
                }
                if b == b'\\' && pos < bytes.len() {
                    pos += 1;
                }
            }
            pos
        }
        _ => 1,
    }
}

// Only diagnose delimiter mismatches outside literals and comments. Skip
// constructs we cannot distinguish lexically instead of claiming a full parse.
fn delimiters(ext: &str, source: &str) -> Option<String> {
    static PY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?s)#[^\n]*|'''(?:\\.|.)*?'''|"""(?:\\.|.)*?"""|'(?:\\.|[^'\\])*'|"(?:\\.|[^"\\])*"|[()\[\]{}]"#).unwrap()
    });
    static CODE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?s)//[^\n]*|/\*.*?\*/|'(?:\\.|[^'\\\n])*'|"(?:\\.|[^"\\])*"|\x60(?:\\.|[^\x60\\])*\x60|[()\[\]{}]"#).unwrap()
    });
    if ext == "rs" {
        let bytes = source.as_bytes();
        let mut pos = 0;
        let mut line = 1;
        return balance(std::iter::from_fn(|| {
            while let Some(&b) = bytes.get(pos) {
                let token = &bytes[pos..];
                let n = rust_token(token);
                pos += n;
                if matches!(b, b'(' | b')' | b'[' | b']' | b'{' | b'}') {
                    return Some((b, line));
                }
                line += token[..n].iter().filter(|&&b| b == b'\n').count();
            }
            None
        }));
    }
    let python = matches!(ext, "py" | "pyi");
    let re = if python { &*PY } else { &*CODE };
    let mut line = 1;
    let mut pos = 0;
    let mut ambiguous = false;
    let result = balance(re.find_iter(source).map(|token| {
        if !python && source[pos..token.start()].contains('/') {
            ambiguous = true;
        }
        line += source[pos..token.end()]
            .bytes()
            .filter(|&b| b == b'\n')
            .count();
        pos = token.end();
        (token.as_str().as_bytes()[0], line)
    }));
    if ambiguous { None } else { result }
}

fn balance(tokens: impl Iterator<Item = (u8, usize)>) -> Option<String> {
    let mut stack = Vec::new();
    for (token, line) in tokens {
        match char::from(token) {
            '(' => stack.push((')', line)),
            '[' => stack.push((']', line)),
            '{' => stack.push(('}', line)),
            close @ (')' | ']' | '}')
                if stack.pop().is_none_or(|(expected, _)| expected != close) =>
            {
                return Some(format!("unexpected {close} at line {line}"));
            }
            _ => {}
        }
    }
    let (expected, line) = stack.last()?;
    Some(format!("missing {expected} for opener on line {line}"))
}

fn toml_problem(source: &str) -> Option<String> {
    for (i, line) in source.lines().enumerate() {
        let text = line.trim();
        if text.contains("\"\"\"") || text.contains("'''") {
            return None;
        }
        if text.is_empty() || text.starts_with('#') {
            continue;
        }
        let text = text.split('#').next()?.trim_end();
        if text.starts_with('[') && !text.ends_with(']') {
            return Some(format!("incomplete table header at line {}", i + 1));
        }
        if text.ends_with('=') {
            return Some(format!("missing value at line {}", i + 1));
        }
        // Nested arrays may span several lines. Only check unambiguous statements.
        if text.ends_with('[') || text.ends_with(',') {
            return None;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rust_lifetimes_labels_literals_and_comments() {
        for source in [
            "fn f<'a>(x: &'a str) {}",
            "fn borrow<'a, 'b>(s: &'a str) -> &'static str { \"ok\" }",
            "fn f() { 'outer: loop { break 'outer; } }",
            "fn f<'한글>(x: &'한글 str, y: &'_ str) {}",
            "fn f<'r#gen>(x: &'r#gen str) {}",
            r#"fn f() { let _ = (b'a', b']', '\'', '"', '}', '\u{1F600}', '⌚', '\\', b'\x5b'); }"#,
            r####"fn f() { let _ = (r#""]"#, br###""##}"###, cr"(", c"}", b"\"["); }"####,
            "fn f() { /* /* */ ] // */ let _ = 1; // }\n }",
            "fn f() { let _ = \"//\\\"\n}/*\"; }",
        ] {
            assert_eq!(diagnostic(Path::new("lib.rs"), source), None, "{source}");
        }
    }

    #[test]
    fn rust_reports_real_errors_even_after_raw_strings_and_nested_comments() {
        for (source, expected) in [
            ("fn f<'a>(x: &'a str] {}", "unexpected ] at line 1"),
            (
                "fn f() {\n 'outer: loop { break 'outer; }",
                "missing } for opener on line 1",
            ),
            (
                "fn f() { let _ = r#\"foo\n\" }\"#;\n]",
                "unexpected ] at line 3",
            ),
            (
                "fn f() { let r#type = br\"(]\"; (}",
                "unexpected } at line 1",
            ),
            ("fn f() { /* /* */ }\n */\n [ }", "unexpected } at line 3"),
            (
                r#"fn f() { let _ = ('\u{1F600}', b'['); ]"#,
                "unexpected ] at line 1",
            ),
        ] {
            assert_eq!(
                delimiters("rs", source).as_deref(),
                Some(expected),
                "{source}"
            );
        }
    }

    #[test]
    fn rust_repository_sources_have_balanced_delimiters() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..");
        let mut failures = Vec::new();
        let mut count = 0;
        for entry in ignore::WalkBuilder::new(root.join("native"))
            .add(root.join(".github"))
            .parents(false)
            .ignore(false)
            .git_global(false)
            .build()
        {
            let entry = entry.unwrap();
            let path = entry.path();
            if path.extension().is_some_and(|ext| ext == "rs")
                && entry.file_type().unwrap().is_file()
            {
                count += 1;
                // Exercise the lexer even on files above the editor's size limit.
                if let Some(issue) = delimiters("rs", &std::fs::read_to_string(path).unwrap()) {
                    failures.push((path.to_owned(), issue));
                }
            }
        }
        eprintln!("Checked {count} Rust sources, {} warnings", failures.len());
        assert!(count > 0 && failures.is_empty(), "{failures:#?}");
    }
}
