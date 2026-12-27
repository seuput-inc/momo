use std::sync::LazyLock;

use icu_normalizer::ComposingNormalizerBorrowed;
use percent_encoding::percent_decode_str;
use regex::Regex;

use super::{FILE_LIMIT, Reason, Result};

// Supplement the shared redactor with credential formats found outside log lines,
// including split assignments, auth headers, temporary credentials and JWTs.
static CREDENTIAL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?ix)
        (?: authorization | (?:set-)?cookie | api[-_\s]?key | private[-_\s]?key
          | token | (?:client[-_\s]?)?secret | pass(?:word|wd) | pwd | access[-_]?key
          | credential | x-amz-signature | 비밀번호 )
            [\\'"]* \s* [:=] \s* \S
        | \bbearer \s+ \S+
        | :// [^\s/?\#]+ @ [^\s/]
        | ----- \s* begin [^\r\n-]* private \s+ key
        | (?: gh[pousr]_ | github_pat_ | glpat- | sk- | [rs]k_(?:live|test)_
            | whsec_ | xox[baprs]- | xapp- | npm_ | pypi- | ya29\. ) [a-z0-9_-]{12,}
        | (?: AKIA | ASIA ) [a-z0-9]{16}
        | AIza [a-z0-9_-]{30,}
        | eyJ [a-z0-9_-]+ \. [a-z0-9_-]+ \. [a-z0-9_-]+
    "#,
    )
    .expect("home credential patterns")
});

// Email, international and domestic telephone numbers, Korean resident numbers,
// US social security numbers and payment card groups.
static PERSONAL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?ix)
        [\w.+%-]+ @ [\w-]+ (?: \. [\w-]+ )* \. \p{L}{2,}
        | (?:^|[^0-9]) (?:
              \+ [0-9] (?: [\x20().-]* [0-9] ){8,14}
            | 0 (?:1[016789]|2|[3-6][1-5]|70) [\x20.-]? [0-9]{3,4} [\x20.-]? [0-9]{4}
            | \(? [0-9]{3} \)? [\x20.-] [0-9]{3} [\x20.-] [0-9]{4}
            | [0-9]{6} [\x20-]? [1-8] [0-9]{6}
            | [0-9]{3} - [0-9]{2} - [0-9]{4}
            | (?: [0-9]{4} [\x20-]? ){3} [0-9]{4}
        ) (?:$|[^0-9])
    "#,
    )
    .expect("home personal information patterns")
});

// A bare macOS profile needs a boundary so projects/users/guide.md is portable.
// Preserve the existing check for a nested path inside a profile.
static PROFILE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?ix)
          [a-z]:[/\\]+Users[/\\]+ [^\s/\\]
        | (?: ^ | [^\w./\\-] | file:// ) /Users/ [^\s/\\]
        | /Users/ [^\s/\\]+ [/\\]
    "#,
    )
    .expect("home profile paths")
});

// The repository contains portable knowledge only. These fields belong in the
// local binding, index or receipt, even if they arrive inside quoted JSON.
static INTERNAL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?imx)
        \b (?: momo[-_][a-z0-9_-]+ | (?:session|device|agent|bot|task|work|item|binding|dispatch|op|proposal)[-_]?id
            | (?:task|item)[-_]?(?:number|no) | search[-_]?score | index[-_]?version
            | (?:세션|기기|작업)\s*(?:id|번호) | embeddings? | idempotency[-_]?key )
            [\\'"]* \s* [:=] \s* \S
        | <momo-(?:agent-message|mail|worker)\b
        | \bmomo://
        | ^ [\x20\t]* ['"]? momo ['"]? \s* : \s* \S
    "#).expect("home internal metadata patterns")
});

pub(super) fn invisible(c: char) -> bool {
    matches!(c, '\u{ad}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}' | '\u{feff}')
}

/// Inspect a normalized view, never return or store that view as the document.
pub fn validate_text(text: &str) -> Result<()> {
    check(text).map_err(Reason::error)
}

pub(super) fn check(text: &str) -> std::result::Result<(), Reason> {
    if text.len() > FILE_LIMIT {
        return Err(Reason::TooLarge);
    }
    validate_contents(text)
}

/// A unified patch can contain several individually admitted files. Bound
/// the complete response as a batch, then apply the same content checks.
pub fn validate_patch(text: &str) -> Result<()> {
    super::validate_batch(text.len())?;
    validate_contents(text).map_err(Reason::error)
}

fn validate_contents(text: &str) -> std::result::Result<(), Reason> {
    if text
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\t' | '\r' | '\n'))
    {
        return Err(Reason::InvalidText);
    }
    inspect(text)?;
    if text.contains('%') {
        let decoded = percent_decode_str(text).decode_utf8_lossy();
        if decoded != text {
            inspect(&decoded)?;
        }
    }
    Ok(())
}

fn inspect(text: &str) -> std::result::Result<(), Reason> {
    let mut plain = ComposingNormalizerBorrowed::new_nfkc().normalize(text);
    if plain.contains(invisible) {
        plain.to_mut().retain(|c| !invisible(c));
    }
    if CREDENTIAL.is_match(&plain) || INTERNAL.is_match(&plain) {
        return Err(Reason::Secret);
    }
    if PROFILE.is_match(&plain) {
        return Err(Reason::PrivatePath);
    }
    if PERSONAL.is_match(&plain) {
        return Err(Reason::Personal);
    }
    let lines = plain.lines().map(str::to_owned).collect::<Vec<_>>();
    if momo_base::redact::secret_lines(&lines) != lines {
        return Err(Reason::Secret);
    }
    Ok(())
}
