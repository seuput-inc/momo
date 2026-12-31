//! A relaxed match still has to identify one contiguous run of complete
//! lines. Never discard a context line, change a token or cross a newline.
use std::ops::Range;

fn body(line: &str) -> &str {
    line.trim_end_matches(['\r', '\n'])
}

fn indent(line: &str) -> &str {
    &line[..line.len() - line.trim_start_matches([' ', '\t']).len()]
}

// Bound comparisons across *all* hunks, including near-duplicate files.
pub(super) struct Matcher<'a> {
    pub(super) lines: Vec<&'a str>,
    budget: usize,
}

impl<'a> Matcher<'a> {
    pub(super) fn new(source: &'a str) -> Self {
        Self {
            lines: source.split_inclusive('\n').collect(),
            budget: source.len().saturating_mul(32).max(8192),
        }
    }

    pub(super) fn unique(
        &mut self,
        old: &[&str],
        final_newline: bool,
    ) -> Result<Range<usize>, String> {
        if old.is_empty() || old.iter().all(|s| s.trim().is_empty()) {
            return Err("Supply nonblank context".into());
        }
        // Normalize the patch once, even when a long line never matches.
        let expected = old
            .iter()
            .map(|s| (body(s).trim_matches([' ', '\t']), s.ends_with('\n')))
            .collect::<Vec<_>>();
        let mut found = None;
        for (start, candidate) in self.lines.windows(old.len()).enumerate() {
            let mut matches = true;
            for (i, (a, &(b, newline))) in candidate.iter().zip(&expected).enumerate() {
                self.budget = self
                    .budget
                    .checked_sub(a.len() + 1)
                    .ok_or("Too much patch context; use a smaller edit")?;
                if (i + 1 < old.len() || final_newline) && a.ends_with('\n') != newline
                    || body(a).trim_matches([' ', '\t']) != b
                {
                    matches = false;
                    break;
                }
            }
            if matches && found.replace(start..start + old.len()).is_some() {
                return Err("Multiple matches. Supply unique context".into());
            }
        }
        found.ok_or_else(|| "No matching lines. Check context with read_file".into())
    }
}

pub(super) fn replace(
    source: &str,
    old: &str,
    new: &str,
    all: bool,
    limit: usize,
) -> Result<String, String> {
    if old.is_empty() {
        return Err("old_string must not be empty".into());
    }
    if old.len() > limit || new.len() > limit {
        return Err("Replacement exceeds edit limit".into());
    }
    if let Some(start) = source.find(old) {
        if !all && Some(start) != source.rfind(old) {
            return Err("Multiple matches. Supply unique context or set replace_all".into());
        }
        let count = if all { source.matches(old).count() } else { 1 };
        if source
            .len()
            .saturating_add(new.len().saturating_sub(old.len()).saturating_mul(count))
            > limit
        {
            return Err("Replacement exceeds edit limit".into());
        }
        return Ok(source.replace(old, new));
    }
    if all {
        return Err("replace_all requires exact matches".into());
    }
    let mut matcher = Matcher::new(source);
    let before: Vec<_> = old.split_inclusive('\n').collect();
    let span = matcher.unique(&before, old.ends_with('\n'))?;
    let lines = &matcher.lines[span.clone()];
    let prefix = indent(lines[0])
        .strip_suffix(indent(before[0]))
        .ok_or("Check indentation with read_file")?;
    for (a, b) in lines.iter().zip(&before) {
        if !body(b).trim().is_empty() && indent(a).strip_prefix(prefix) != Some(indent(b)) {
            return Err("Inconsistent indentation. Check with read_file".into());
        }
    }
    let mut out = matcher.lines[..span.start].concat();
    let eol = if lines.iter().any(|l| l.ends_with("\r\n")) {
        "\r\n"
    } else {
        "\n"
    };
    for line in new.split_inclusive('\n') {
        if !body(line).is_empty() {
            out.push_str(prefix);
        }
        out.push_str(body(line));
        if line.ends_with('\n') {
            out.push_str(eol);
        }
        if out.len() > limit {
            return Err("Replacement exceeds edit limit".into());
        }
    }
    if !old.ends_with('\n') && lines.last().unwrap().ends_with('\n') {
        out.push_str(eol);
    }
    out.extend(matcher.lines[span.end..].iter().copied());
    Ok(out)
}
