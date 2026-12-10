//! Device-code prompts on gh's terminal. Escape sequences and prompts may straddle reads.
use crate::fs::order::{is_js_space, js_trim};

const DEVICE_URL: &str = "https://github.com/login/device";
const OUTPUT_LIMIT: usize = 20_000;

// The stock terminal returns chunks. Keep the decoder's position across them so colours, cursor
// movements, character-set selectors and window titles never become part of a prompt or code.
#[derive(Default)]
enum Escape {
    #[default]
    Text,
    Start,
    Csi,
    Charset,
    Osc,
    OscTerminator,
}

impl Escape {
    fn push(&mut self, ch: char, text: &mut String) {
        use Escape::*;
        *self = match (&self, ch) {
            (Osc, '\x07') | (OscTerminator, '\\' | '\x07') => Text,
            (Osc | OscTerminator, '\x1b') => OscTerminator,
            (Osc | OscTerminator, _) => Osc,
            (_, '\x1b') => Start,
            (Start, '[') => Csi,
            (Start, ']') => Osc,
            (Start, '(' | ')') => Charset,
            (Csi, ' '..='?') => Csi,
            (Csi, '@'..='~') | (Charset, 'a'..='z' | 'A'..='Z' | '0'..='9') => Text,
            (_, ch) => {
                if ch != '\r' {
                    text.push(ch);
                }
                Text
            }
        };
    }
}

#[derive(Default)]
pub(super) struct Transcript {
    text: String,
    escape: Escape,
    gave_code: bool,
    answered_git: bool,
    opened: bool,
    enter_prompt: bool,
    pressed_enter: bool,
}

pub(super) struct Update {
    pub(super) code: Option<(String, String)>,
    pub(super) enters: u8,
}

// gh's "First copy your one-time code: XXXX-XXXX" and "One-time code (XXXX-XXXX) copied to clipboard".
fn device_code<'a>(text: &'a str, folded: &str) -> Option<&'a str> {
    const LABEL: &str = "one-time code";
    folded.match_indices(LABEL).find_map(|(at, _)| {
        let rest = &text[at + LABEL.len()..];
        let rest = rest
            .strip_prefix(':')
            .map(|s| s.trim_start_matches(is_js_space))
            .or_else(|| rest.trim_start_matches(is_js_space).strip_prefix('('))?;
        let code = rest
            .split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '-')
            .next()?;
        (code.len() >= 6).then_some(code)
    })
}

impl Transcript {
    pub(super) fn push(&mut self, data: &str) -> Update {
        for ch in data.chars() {
            self.escape.push(ch, &mut self.text);
        }
        // String.slice(-20_000) counted UTF-16 code units. Keep a complete character at the cut.
        if self.text.len() > OUTPUT_LIMIT {
            let mut remaining = OUTPUT_LIMIT;
            for (at, ch) in self.text.char_indices().rev() {
                if ch.len_utf16() > remaining {
                    self.text.drain(..at + ch.len_utf8());
                    break;
                }
                remaining -= ch.len_utf16();
            }
        }
        let folded = self.text.to_ascii_lowercase();
        let answer_git =
            !self.answered_git && folded.contains("authenticate git with your github credentials");
        self.answered_git |= answer_git;
        self.enter_prompt = folded.contains("press enter to open");
        let code = if self.gave_code {
            None
        } else {
            device_code(&self.text, &folded).map(|code| {
                let url = self
                    .text
                    .find(DEVICE_URL)
                    .and_then(|at| self.text[at..].split(is_js_space).next())
                    .unwrap_or(DEVICE_URL);
                (code.to_owned(), url.to_owned())
            })
        };
        self.gave_code |= code.is_some();
        Update {
            code,
            enters: u8::from(answer_git) + u8::from(self.release_enter()),
        }
    }

    pub(super) fn open(&mut self) -> bool {
        self.opened = true;
        self.release_enter()
    }

    fn release_enter(&mut self) -> bool {
        let release = self.opened && self.enter_prompt && !self.pressed_enter;
        self.pressed_enter |= release;
        release
    }

    pub(super) fn tail(&self) -> String {
        let mut lines: Vec<_> = js_trim(&self.text)
            .rsplit('\n')
            .filter(|s| !s.is_empty())
            .take(3)
            .collect();
        lines.reverse();
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_split_gh_prompts_and_answers_each_only_once() {
        let mut log = Transcript::default();
        assert_eq!(log.push("Authentica\x1b[").enters, 0);
        assert_eq!(log.push("1mte Git with your GitHub credentials").enters, 1);
        assert!(log.push("\r\nFirst copy your ONE-time ").code.is_none());
        let update = log.push("code:\u{feff}\x1b(BaBcD-1234\x1b[0m\nPress Enter to open https://github.com/login/device?flow=1 in your browser");
        assert_eq!(
            update.code,
            Some(("aBcD-1234".into(), format!("{DEVICE_URL}?flow=1")))
        );
        assert_eq!(update.enters, 0);
        assert!(log.open());
        assert!(!log.open());
        let update = log.push("\n");
        assert_eq!(update.enters, 0);
        assert!(update.code.is_none());
    }

    #[test]
    fn an_early_open_waits_for_the_prompt_and_a_window_title_is_never_a_code() {
        let mut log = Transcript::default();
        assert!(log.push("\x1b]0;one-time code: HIDDEN-00").code.is_none());
        assert_eq!(
            log.push("\x1b\\One-time code (AUTH-0001) copied to clipboard")
                .code,
            Some(("AUTH-0001".into(), DEVICE_URL.into()))
        );
        assert!(!log.open());
        assert_eq!(log.push("Press enter to open").enters, 1);
        assert_eq!(log.push("Press enter to open").enters, 0);
    }

    #[test]
    fn bounds_the_transcript_in_utf16_units_and_keeps_three_nonempty_exit_lines() {
        let mut log = Transcript::default();
        log.push(&format!("prefix{}", "😀".repeat(10_000)));
        assert_eq!(log.tail(), "😀".repeat(10_000));
        log.push("\r\none\n\ntwo\nthree\nfour\n");
        assert_eq!(log.tail(), "two\nthree\nfour");
    }
}
