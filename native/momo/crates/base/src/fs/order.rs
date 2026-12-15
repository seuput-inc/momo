//! Text rules the TypeScript took from the JavaScript engine: name order (`Intl.Collator(locale, { numeric: true })`,
//! ICU's collation with the same locale), `toLocaleLowerCase`, and what `trim` removes.

use std::cmp::Ordering;

use icu_casemap::CaseMapper;
use icu_collator::options::CollatorOptions;
use icu_collator::preferences::CollationNumericOrdering;
use icu_collator::{Collator, CollatorBorrowed, CollatorPreferences};
use icu_locale_core::Locale;

pub use crate::js_space::{is_js_space, js_trim};

/// Name order for every listing: numeric runs compare as numbers (`file-2` before `file-10`), the rest as ICU's
/// collation for `locale` (main passes the locale its `Intl.Collator` resolves).
pub struct NameOrder {
    collator: CollatorBorrowed<'static>,
    locale: Locale,
}

impl NameOrder {
    pub fn new(locale: &str) -> NameOrder {
        Self::with(locale, true)
    }

    /// `a.localeCompare(b)` under `locale`: the same collation, digits compared one by one (`item10` before `item2`).
    pub fn text(locale: &str) -> NameOrder {
        Self::with(locale, false)
    }

    fn with(locale: &str, numeric: bool) -> NameOrder {
        let locale = Locale::try_from_str(locale).unwrap_or(Locale::UNKNOWN);
        let collator = Self::collator(&locale, numeric)
            .or_else(|| Self::collator(&Locale::UNKNOWN, numeric))
            .unwrap_or_else(|| unreachable!("the root collation is compiled in"));
        NameOrder { collator, locale }
    }

    fn collator(locale: &Locale, numeric: bool) -> Option<CollatorBorrowed<'static>> {
        let mut prefs = CollatorPreferences::from(locale);
        if numeric {
            prefs.numeric_ordering = Some(CollationNumericOrdering::True);
        }
        Collator::try_new(prefs, CollatorOptions::default()).ok()
    }

    pub fn compare(&self, a: &str, b: &str) -> Ordering {
        self.collator.compare(a, b)
    }

    /// `text.toLocaleLowerCase()` under this locale.
    pub fn lowercase(&self, text: &str) -> String {
        CaseMapper::new()
            .lowercase_to_string(text, &self.locale.id)
            .into_owned()
    }
}

/// JavaScript's LineTerminator as a UTF-16 unit: what ends a line for a regular expression's `.`.
pub fn is_js_line_terminator(unit: u16) -> bool {
    matches!(unit, 0x0a | 0x0d | 0x2028 | 0x2029)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorts_numbers_by_value() {
        let order = NameOrder::new("en-US");
        let mut names = vec![
            "file-10.txt",
            "file-2.txt",
            "Notes.md",
            "file-1.txt",
            "file-010.txt",
        ];
        names.sort_by(|a, b| order.compare(a, b));
        // What `["…"].sort(new Intl.Collator("en-US", { numeric: true }).compare)` gives in node 24.
        assert_eq!(
            names,
            [
                "file-1.txt",
                "file-2.txt",
                "file-10.txt",
                "file-010.txt",
                "Notes.md"
            ]
        );
    }

    #[test]
    fn falls_back_to_the_root_order_for_a_locale_it_cannot_read() {
        let order = NameOrder::new("not a locale");
        assert_eq!(order.compare("a2", "a10"), Ordering::Less);
    }

    #[test]
    fn lowercases_by_locale() {
        assert_eq!(
            NameOrder::new("en-US").lowercase("ÎSTANBUL ΟΔΟΣ"),
            "îstanbul οδος"
        );
        assert_eq!(NameOrder::new("tr").lowercase("KIRMIZI İ"), "kırmızı i");
    }

    #[test]
    fn matches_javascript_whitespace() {
        // All code points matching /\s/ in Node.
        let spaces: Vec<_> = ('\0'..=char::MAX)
            .filter(|&c| is_js_space(c))
            .map(u32::from)
            .collect();
        assert_eq!(
            spaces,
            [
                9, 10, 11, 12, 13, 32, 0xa0, 0x1680, 0x2000, 0x2001, 0x2002, 0x2003, 0x2004,
                0x2005, 0x2006, 0x2007, 0x2008, 0x2009, 0x200a, 0x2028, 0x2029, 0x202f, 0x205f,
                0x3000, 0xfeff,
            ]
        );
    }

    #[test]
    fn trims_what_javascript_trims() {
        assert_eq!(js_trim("\u{feff}\u{3000} x \u{2029}"), "x");
        assert_eq!(js_trim("\u{85}x"), "\u{85}x");
    }
}
