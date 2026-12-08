//! The one-line texts a routine trigger fires with (was `src/main/routines/source.ts`' `clip` and `describeCommits`).

use crate::control::js::number;
use crate::fs::order::{is_js_space, js_trim};

const COMMAND_LINES_MAX: usize = 10;
const COMMAND_LINE_CHARS: usize = 100;

/// One line of at most `max` characters (code points), `…` marking a cut: runs of JavaScript's white space are one
/// space, the ends trimmed.
pub fn clip(text: &str, max: usize) -> String {
    let mut line = String::with_capacity(text.len());
    let mut space = false;
    for c in text.chars() {
        if is_js_space(c) {
            space = true;
            continue;
        }
        if space {
            line.push(' ');
            space = false;
        }
        line.push(c);
    }
    if space {
        line.push(' ');
    }
    let line = js_trim(&line);
    if line.chars().count() <= max {
        return line.to_owned();
    }
    let mut cut: String = line.chars().take(max.saturating_sub(1)).collect();
    cut.push('…');
    cut
}

/// `3 new commits on main: abc1234 Fix …; def5678 …`: the newest lines (at most ten) of `total` new commits.
pub fn describe_commits(place: &str, total: f64, lines: &[String]) -> String {
    let shown: Vec<String> = lines
        .iter()
        .take(COMMAND_LINES_MAX)
        .map(|line| clip(line, COMMAND_LINE_CHARS))
        .collect();
    let more = total - shown.len() as f64;
    let plural = if total == 1.0 { "" } else { "s" };
    let tail = if more > 0.0 {
        format!("; and {} more", number(more))
    } else {
        String::new()
    };
    format!(
        "{} new commit{plural} on {place}: {}{tail}",
        number(total),
        shown.join("; ")
    )
}
