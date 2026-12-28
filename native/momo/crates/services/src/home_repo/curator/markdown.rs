//! Ordinary Markdown and lossless YAML edits shared by the two curator passes.
use std::collections::BTreeSet;

use momo_base::yaml;
use serde_json::json;

use super::{DocumentEdit, Error, Result};

pub mod report;

pub fn target(path: &str) -> String {
    path.split('/')
        .map(|part| {
            url::form_urlencoded::byte_serialize(part.as_bytes())
                .collect::<String>()
                .replace('+', "%20")
        })
        .collect::<Vec<_>>()
        .join("/")
}

// Wiki links are rooted, but frontmatter relationships are relative to the
// source document, including a decision nested under an owner's subdirectory.
pub fn relation(from: &str, to: &str) -> String {
    let depth = from.matches('/').count();
    let common = from
        .split('/')
        .zip(to.split('/'))
        .take(depth)
        .take_while(|(a, b)| a == b)
        .count();
    format!(
        "{}{}",
        "../".repeat(depth - common),
        target(&to.split('/').skip(common).collect::<Vec<_>>().join("/"))
    )
}

pub fn newline(text: &str) -> &'static str {
    if text.contains("\r\n") { "\r\n" } else { "\n" }
}

/// Add only missing list entries. Keep unrelated headings and hand-edited
/// content, including prose in a seeded index, byte for byte.
pub fn list(text: &mut String, heading: &str, entries: impl IntoIterator<Item = String>) {
    let mut missing: BTreeSet<_> = entries.into_iter().collect();
    for line in text.lines() {
        missing.remove(line);
    }
    if missing.is_empty() {
        return;
    }
    let lf = newline(text);
    let marker = format!("## {heading}");
    let mut at = 0;
    let mut found = false;
    for line in text.split_inclusive('\n') {
        at += line.len();
        if line.trim_end() == marker {
            found = true;
            break;
        }
    }
    if !found {
        text.push_str(&format!("{lf}{marker}{lf}"));
        at = text.len();
    }
    let mut additions = String::from(lf);
    for line in missing {
        additions.push_str(&line);
        additions.push_str(lf);
    }
    text.insert_str(at, &additions);
}

pub fn related<'a>(text: &mut String, links: impl IntoIterator<Item = &'a str>) {
    list(
        text,
        "Related",
        links
            .into_iter()
            .map(|path| format!("- [[{}]]", target(path))),
    );
}

pub fn frontmatter(text: &str) -> Result<(usize, usize, usize)> {
    let start = text.find('\n').ok_or(Error::Forbidden)? + 1;
    if text[..start].trim_start_matches('\u{feff}').trim_end() != "---" {
        return Err(Error::Forbidden);
    }
    let mut end = start;
    for line in text[start..].split_inclusive('\n') {
        if matches!(line.trim_end(), "---" | "...") {
            return Ok((start, end, end + line.len()));
        }
        end += line.len();
    }
    Err(Error::Forbidden)
}

pub fn supersede(old: &mut DocumentEdit, successor: &str) -> Result<()> {
    let text = &old.markdown;
    let lf = newline(text);
    let (start, end, _) = frontmatter(text)?;
    let changed = yaml::edit(
        &text[start..end],
        &json!({"status":"active"}),
        &json!({"status":"superseded","superseded_by":relation(&old.path,successor)}),
    )
    .map_err(|_| Error::Forbidden)?;
    old.markdown = format!(
        "{}{}{lf}{}{lf}Superseded by [[{}]].{lf}",
        &text[..start],
        changed.trim_end_matches(['\r', '\n']),
        &text[end..],
        target(successor)
    );
    Ok(())
}
