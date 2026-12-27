//! Local-only recovery for imported Markdown and proposals, never for owner edits.
//! Drop whole affected lines. In particular, stripping the key of a split
//! assignment or a PEM header first would leave a value that looks harmless.
use super::*;
use crate::home_repo::firewall::BATCH_LIMIT;
use momo_base::{redact, vt};

fn discard_sensitive(plain: &str, discard: &mut [bool]) -> std::result::Result<(), Reason> {
    let lines: Vec<_> = plain.lines().collect();
    // An escape introduced a line break. A clean view is harmless, otherwise
    // never guess which source lines made up a decoded secret.
    if lines.len() != discard.len() {
        return inspect(plain);
    }
    let starts: Vec<_> = std::iter::once(0)
        .chain(plain.match_indices('\n').map(|(at, _)| at + 1))
        .take(lines.len())
        .collect();
    let affected = |found: regex::Match<'_>| {
        let first = starts.partition_point(|&byte| byte <= found.start()) - 1;
        let end = starts.partition_point(|&byte| byte < found.end());
        first..end
    };
    for found in ASSIGNMENT.find_iter(plain) {
        let range = affected(found);
        let (first, end) = (range.start, range.end);
        discard[range].fill(true);
        // Include the continuation of a YAML block scalar or indented metadata.
        if found.as_str().ends_with(['|', '>', '[', '{']) || first + 1 < end {
            let indent = lines[first].len() - lines[first].trim_start().len();
            for i in end..lines.len() {
                if !lines[i].trim().is_empty()
                    && lines[i].len() - lines[i].trim_start().len() <= indent
                {
                    break;
                }
                discard[i] = true;
            }
        }
    }
    // An input field may start in the middle of a private key.
    for key in PRIVATE_KEY.captures_iter(plain) {
        if let Some(end) = key.name("orphan") {
            discard[..affected(end).end].fill(true);
        } else if let Some(block) = key.get(0) {
            discard[affected(block)].fill(true);
        }
    }
    for found in CREDENTIAL.find_iter(plain).chain(INTERNAL.find_iter(plain)) {
        discard[affected(found)].fill(true);
    }
    // The full-text checks above cover spans. Only allocate line copies for
    // the shared redactor in small groups, including on newline-heavy logs.
    let mut continuation = false;
    for (batch, skipped) in lines.chunks(256).zip(discard.chunks_mut(256)) {
        let check: Vec<_> = batch.iter().map(|line| (*line).to_owned()).collect();
        for ((line, masked), drop) in check.iter().zip(redact::secret_lines(&check)).zip(skipped) {
            // A wrapped token no longer has a recognizable prefix.
            *drop |= continuation || *line != masked || PERSONAL.is_match(line);
            continuation = *drop && line.trim_end().ends_with('\\');
        }
    }
    Ok(())
}

fn portable(line: &str) -> Cow<'_, str> {
    PROFILE.replace_all(line, |m: &Captures<'_>| {
        let edge = m.name("edge").map_or("", |s| s.as_str());
        let tail = m.name("tail").or_else(|| m.name("nested"));
        // A Windows account, quoted path or path with another separator
        // can include a multi-word profile. Keep prose after bare Unix names.
        if tail.is_none() && m.name("windows").is_none() && !matches!(edge, "'" | "\"" | "\x60") {
            return format!("{edge}<home>{}", &m["extra"]);
        }
        let path = tail.map_or("", |s| s.as_str());
        format!(
            "{edge}<home>{}",
            path.replace("\\\\", "/").replace('\\', "/")
        )
    })
}

pub fn sanitize(text: &str) -> Option<String> {
    sanitize_lines(text, |_| true)
}

pub fn sanitize_lines(text: &str, mut keep: impl FnMut(&str) -> bool) -> Option<String> {
    // Never retain a suffix that might be inside a discarded private block.
    // A full batch is the largest input window. An incomplete final line is
    // unconditionally discarded, and only admitted lines count below.
    let text = if text.len() > BATCH_LIMIT {
        let prefix = &text[..text.floor_char_boundary(BATCH_LIMIT)];
        &prefix[..=prefix.rfind('\n')?]
    } else {
        text
    };
    // Do not turn a terminal escape into part of a token or a file name.
    let mut clean = vt::strip_vt_control_characters(text);
    if clean.contains(strip) {
        clean.to_mut().retain(|c| !strip(c));
    }
    let mut discard = vec![false; clean.split_inclusive('\n').count()];
    // A control sequence can consume the first character of an assignment
    // or a token. Check before stripping as well as after joining fragments.
    if clean != text {
        inspect_views(text, |view| discard_sensitive(view, &mut discard)).ok()?;
    }
    inspect_views(&clean, |view| discard_sensitive(view, &mut discard)).ok()?;
    let mut result = String::with_capacity(clean.len().min(FILE_LIMIT));
    for (line, drop) in clean.split_inclusive('\n').zip(discard) {
        if drop || line.len() > FILE_LIMIT || !keep(line) {
            continue;
        }
        let line = portable(line);
        if result.len() + line.len() > FILE_LIMIT {
            break;
        }
        result.push_str(&line);
    }
    // Check the actual retained bytes, including joins produced by removal.
    validate_text(&result).ok()?;
    result
        .lines()
        .any(|line| {
            let line = line.trim();
            !line.starts_with("~~~")
                && !line.starts_with("```")
                && line != "<home>"
                && line.chars().any(char::is_alphanumeric)
        })
        .then_some(result)
}
