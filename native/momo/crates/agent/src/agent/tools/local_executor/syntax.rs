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

// Only diagnose delimiter mismatches outside literals and comments. Skip
// constructs we cannot distinguish lexically instead of claiming a full parse.
fn delimiters(ext: &str, source: &str) -> Option<String> {
    static PY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?s)#[^\n]*|'''(?:\\.|.)*?'''|"""(?:\\.|.)*?"""|'(?:\\.|[^'\\])*'|"(?:\\.|[^"\\])*"|[()\[\]{}]"#).unwrap()
    });
    static CODE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?s)//[^\n]*|/\*.*?\*/|'(?:\\.|[^'\\\n])*'|"(?:\\.|[^"\\])*"|\x60(?:\\.|[^\x60\\])*\x60|[()\[\]{}]"#).unwrap()
    });
    let re = match ext {
        "py" | "pyi" => &*PY,
        "rs" if source.contains("r#") || source.contains("r\"") => return None,
        _ => &*CODE,
    };
    let mut stack = Vec::new();
    let mut line = 1;
    let mut pos = 0;
    for token in re.find_iter(source) {
        let between = &source[pos..token.start()];
        if !matches!(ext, "rs" | "py" | "pyi") && between.contains('/') {
            return None;
        }
        line += source[pos..token.end()]
            .bytes()
            .filter(|&b| b == b'\n')
            .count();
        pos = token.end();
        match token.as_str() {
            "(" => stack.push((")", line)),
            "[" => stack.push(("]", line)),
            "{" => stack.push(("}", line)),
            close @ (")" | "]" | "}")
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
