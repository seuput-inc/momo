//! A password timer holds the clipboard revision, never the password.

pub struct PasswordCopy(pub i64);

impl PasswordCopy {
    pub fn schedule(self, after: impl FnOnce(i64, Self)) {
        after(60_000, self);
    }

    pub fn expire(self, current: i64, clear_owned: impl FnOnce()) {
        if self.0 == current {
            clear_owned();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::PasswordCopy;

    /// A clipboard whose revision counts writes, with the password timers on a fake clock.
    #[derive(Default)]
    struct Clipboard {
        text: String,
        revision: i64,
        now: i64,
        timers: Vec<(i64, PasswordCopy)>,
    }

    impl Clipboard {
        fn replace(&mut self, text: &str) {
            self.text = text.to_owned();
            self.revision += 1;
        }

        fn write_password(&mut self, text: &str) {
            self.replace(text);
            let now = self.now;
            let timers = &mut self.timers;
            PasswordCopy(self.revision).schedule(|ms, copy| timers.push((now + ms, copy)));
        }

        fn advance(&mut self, ms: i64) {
            self.now += ms;
            let (due, waiting) = std::mem::take(&mut self.timers)
                .into_iter()
                .partition(|(at, _)| *at <= self.now);
            self.timers = waiting;
            for (_, copy) in due {
                let text = &mut self.text;
                copy.expire(self.revision, || text.clear());
            }
        }
    }

    #[test]
    fn a_password_is_cleared_after_a_minute_when_still_there() {
        let mut clipboard = Clipboard::default();
        clipboard.write_password("tok");
        clipboard.advance(59_000);
        assert_eq!(clipboard.text, "tok");
        clipboard.advance(1_000);
        assert_eq!(clipboard.text, "");
    }

    #[test]
    fn another_copy_is_left_alone_even_of_the_same_text() {
        for text in ["something the user copied", "tok"] {
            let mut clipboard = Clipboard::default();
            clipboard.write_password("tok");
            clipboard.replace(text);
            clipboard.advance(120_000);
            assert_eq!(clipboard.text, text);
        }
    }

    #[test]
    fn a_second_copy_of_the_same_password_gets_its_full_lifetime() {
        let mut clipboard = Clipboard::default();
        clipboard.write_password("tok");
        clipboard.advance(59_000);
        clipboard.write_password("tok");
        clipboard.advance(1_000);
        assert_eq!(clipboard.text, "tok");
        clipboard.advance(59_000);
        assert_eq!(clipboard.text, "");
    }
}
