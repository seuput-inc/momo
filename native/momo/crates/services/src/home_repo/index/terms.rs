//! The two search streams use the token boundaries from ai-memory-store's V87
//! and V100. Its database lives in another workspace with a different SQLite.
//! Keep the identifier intact in the primary column and expand only in *_parts.

use icu_normalizer::ComposingNormalizerBorrowed;

pub(super) fn normalized(text: &str) -> String {
    ComposingNormalizerBorrowed::new_nfc()
        .normalize(text.trim())
        .to_lowercase()
}

pub(super) fn parts(text: &str) -> String {
    let mut words = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut previous = ' ';
    while let Some(ch) = chars.next() {
        let boundary = ch.is_uppercase()
            && (previous.is_lowercase()
                || previous.is_ascii_digit()
                || (previous.is_uppercase() && chars.peek().is_some_and(|c| c.is_lowercase())));
        if boundary || script_change(previous, ch) {
            words.push(' ');
        }
        words.push(if matches!(ch, '-' | '_') { ' ' } else { ch });
        previous = ch;
    }
    words
}

fn script_change(a: char, b: char) -> bool {
    !(a.is_ascii() && b.is_ascii())
        && a.is_alphanumeric()
        && b.is_alphanumeric()
        && cjk(a) != cjk(b)
}

fn cjk(ch: char) -> bool {
    matches!(ch as u32,
        0x1100..=0x11ff | 0x2e80..=0x2fff | 0x3005..=0x3006 | 0x3031..=0x3035 | 0x303b
        | 0x3040..=0x30ff | 0x3130..=0x318f | 0x31f0..=0x31ff | 0x3400..=0x4dbf
        | 0x4e00..=0x9fff | 0xa960..=0xa97f | 0xac00..=0xd7af | 0xd7b0..=0xd7ff
        | 0xf900..=0xfaff | 0xff66..=0xff9f | 0x20000..=0x323af)
        && ch.is_alphanumeric()
}

fn bigrams(run: &str, out: &mut String) {
    for (left, right) in run.chars().zip(run.chars().skip(1)) {
        out.push(left);
        out.push(right);
        out.push(' ');
    }
}

pub(super) fn cjk_terms(text: &str) -> String {
    let mut terms = String::new();
    for run in text.split(|c| !cjk(c)).filter(|s| !s.is_empty()) {
        for ch in run.chars() {
            terms.push(ch);
            terms.push(' ');
        }
        bigrams(run, &mut terms);
    }
    terms
}

// Like ai-memory's Hangul prefix expansion, add a fallback and retain the
// original. Two syllables must remain after removing the longest suffix.
pub(super) fn stem(word: &str) -> Option<&str> {
    if !word.chars().all(|ch| ('가'..='힣').contains(&ch)) {
        return None;
    }
    [
        "하려면",
        "합니다",
        "하기",
        "에서는",
        "에서도",
        "으로는",
        "으로도",
        "까지는",
        "까지도",
        "부터는",
        "에서",
        "으로",
        "까지",
        "부터",
        "에게",
        "한테",
        "처럼",
        "보다",
        "마다",
        "조차",
        "라도",
        "이나",
        "에는",
        "에도",
        "은",
        "는",
        "이",
        "가",
        "을",
        "를",
        "도",
        "로",
        "에",
        "의",
        "와",
        "과",
        "랑",
        "만",
        "요",
        "서",
    ]
    .iter()
    .find_map(|ending| word.strip_suffix(ending))
    .filter(|stem| stem.chars().count() >= 2)
}

pub(super) struct Query {
    pub identifier: Option<String>,
    pub primary: String,
    pub all: Option<String>,
    pub prefix: Option<String>,
    pub cjk: String,
    pub words: Vec<String>,
    pub literal: String,
}

fn phrase(run: &str) -> String {
    let mut terms = String::new();
    bigrams(run, &mut terms);
    let words = if terms.is_empty() {
        run
    } else {
        terms.trim_end()
    };
    format!(r#""{words}""#)
}

impl Query {
    // Never pass user syntax to MATCH. Even a partial quote, operator or
    // parenthesis during interactive search must be safe and bounded.
    pub fn new(text: &str) -> Self {
        let mut words = Vec::new();
        let mut groups = Vec::new();
        let mut cjk_queries = Vec::new();
        let raw = ComposingNormalizerBorrowed::new_nfc().normalize(text);
        // Keep code identifiers intact, but let the two scripts in e.g.
        // Docker복구 contribute independently even when the title has spaces.
        let mut spaced = String::with_capacity(raw.len());
        let mut previous = ' ';
        for ch in raw.chars() {
            if script_change(previous, ch) {
                spaced.push(' ');
            }
            spaced.push(ch);
            previous = ch;
        }
        let mut prefix = None;
        for word in spaced
            .split(|ch: char| !ch.is_alphanumeric() && !matches!(ch, '-' | '_'))
            .filter(|word| word.chars().any(char::is_alphanumeric))
            .take(32)
        {
            let lower = word.to_lowercase();
            if words.contains(&lower) {
                continue;
            }
            words.push(lower);
            let mut variants = vec![format!(r#""{word}""#)];
            let split = parts(word);
            if split != word {
                variants.push(format!(r#""{split}""#));
            }
            if let Some(noun) = stem(word) {
                variants.push(format!(r#""{noun}""#));
            }
            // Prefix only the last unfinished identifier. Short prefixes
            // such as a single letter can expand to most of the dictionary.
            prefix = (word.is_ascii() && word.len() >= 3).then(|| {
                variants
                    .iter()
                    .map(|v| format!("{v}*"))
                    .collect::<Vec<_>>()
                    .join(" OR ")
            });
            groups.push(variants.join(" OR "));
            for run in word.split(|ch| !cjk(ch)).filter(|s| !s.is_empty()) {
                cjk_queries.push(phrase(run));
                if let Some(noun) = stem(run) {
                    cjk_queries.push(phrase(noun));
                }
                if cjk_queries.len() >= 64 {
                    break;
                }
            }
        }
        let primary = groups.join(" OR ");
        let identifier = match words.as_slice() {
            [word] if word.is_ascii() && primary.contains(" OR ") => Some(format!(r#""{word}""#)),
            _ => None,
        };
        let all = if groups.len() > 1 {
            if let Some(last) = prefix.take() {
                *groups.last_mut().unwrap() = last;
            }
            Some(format!("({})", groups.join(") AND (")))
        } else {
            None
        };
        Self {
            identifier,
            primary,
            all,
            prefix,
            cjk: cjk_queries.join(" OR "),
            words,
            literal: raw.trim().to_lowercase(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_exact_words_and_expands_code_and_cjk_runs() {
        assert_eq!(
            parts("foo_bar-ghAuth createOmpApi HTTPServer XMLHttpRequest"),
            "foo bar gh Auth create Omp Api HTTP Server XML Http Request"
        );
        assert_eq!(
            cjk_terms("日々の test 토큰"),
            "日 々 の 日々 々の 토 큰 토큰 "
        );
        assert_eq!(cjk_terms("日、本"), "日 本 ");
        let query = Query::new("서울에서 東京");
        assert_eq!(query.cjk, r#""서울 울에 에서" OR "서울" OR "東京""#);
        assert_eq!(Query::new("foo_bar").primary, r#""foo_bar" OR "foo bar""#);
        assert_eq!(parts("HTTPServer연결URL"), "HTTP Server 연결 URL");
        assert_eq!(Query::new("Redis잠금에서").words, ["redis", "잠금에서"]);
        assert_eq!(
            Query::new("cold boo").all.as_deref(),
            Some(r#"("cold") AND ("boo"*)"#)
        );
    }
}
