use std::borrow::Cow;
use std::sync::LazyLock;

use icu_normalizer::ComposingNormalizerBorrowed;
use percent_encoding::percent_decode_str;
use regex::{Captures, Regex};

use super::{FILE_LIMIT, Reason, Result};

mod sanitize;
pub use sanitize::Redactor;

// A split assignment covers the value line too, including a quoted string
// that spans several lines. Never retain the tail of an unclosed string.
static ASSIGNMENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?imx)
        (?:
            (?: (?P<credential> authorization | (?:set-)?cookie | api[-_\s]?key | private[-_\s]?key
              | token | (?:client[-_\s]?)?secret | pass(?:word|wd|phrase) | pwd
              | (?:account|access)[-_\s]?key | credential | x-amz-signature | 비밀번호 )
              | \b (?: momo[-_][a-z0-9_-]+ | (?:session|device|agent|bot|task|work|item|binding|dispatch|op|proposal)[-_]?id
                  | (?:task|item)[-_]?(?:number|no) | search[-_]?score | index[-_]?version
                  | (?:세션|기기|작업)\s*(?:id|번호) | embeddings? | idempotency[-_]?key )
            ) [\\'"]* \s* [:=]
          | (?P<flag> --(?:api[-_]key|token|access[-_]token|password|client[-_]secret) ) \s+
          | ^ [\x20\t]* ['"]? momo ['"]? \s* :
        ) \s* (?P<value> " (?: [^"\\] | \\(?s:.) )* (?: " | \\? \z )
                | ' [^']* (?: ' | \z )
                | \x60 [^\x60]* (?: \x60 | \z )
                | \S )
    "#,
    )
    .expect("home private assignments")
});

// Supplement the shared redactor with auth headers, temporary credentials and JWTs.
static CREDENTIAL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?ix)
          \b (?: bearer | authorization \s* : \s* basic ) \s+ (?P<auth> \S+)
        | :// (?P<userinfo> [^\s/?\#]+ ) @ [^\s/]
        | (?: gh[pousr]_ | github_pat_ | glpat- | sk- | [rs]k_(?:live|test)_
            | whsec_ | xox[baprs]- | xapp- | npm_ | pypi- | ya29\. ) [a-z0-9_-]{12,}
        | (?: AKIA | ASIA ) [a-z0-9]{16}
        | AIza [a-z0-9_-]{30,}
        | eyJ [a-z0-9_-]+ \. [a-z0-9_-]+ \. [a-z0-9_-]+
    "#,
    )
    .expect("home credential patterns")
});

// Use the same boundaries during rejection and recovery. A clipped PEM key
// has no end marker, so everything up to the end of the input is private.
static PRIVATE_KEY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?isx)
            ----- \s* begin [^\r\n-]* private \s+ key
            .*? (?: ----- \s* end [^\r\n-]* private \s+ key [^\r\n-]* ----- | \z )
          | (?P<orphan> ----- \s* end [^\r\n-]* private \s+ key )
        ",
    )
    .expect("home private key boundaries")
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

// A bare profile needs a boundary so projects/users/guide.md is portable.
// Preserve the existing check for a nested path inside a profile.
static PROFILE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?ix)
          (?:
              (?P<windows> (?: file:/+ )? [a-z]:[/\\]+Users[/\\]+ )
            | (?: (?P<edge> ^ | [^\w./\\-] ) | file:// ) /(?:Users|home)/+
          ) [^\s/\\] [^\s/\\\x60"<>]*
          (?P<extra> (?: [\x20]+ [^\s/\\\x60"<>]+ )* )
          (?P<tail> [/\\]+ [^\s\x60"<>]* )?
        | /Users/ [^\s/\\]+ (?P<nested> [/\\]+ [^\s\x60"<>]* )
    "#,
    )
    .expect("home profile paths")
});

// Keep agent envelopes and their contents local.
static INTERNAL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?isx)
          <momo-(?:agent-message|mail|worker)\b .*? (?: </momo-(?:agent-message|mail|worker)> | \z )
        | </momo-(?:agent-message|mail|worker)\b
        | \bmomo://
    ",
    )
    .expect("home internal metadata patterns")
});

pub(super) fn invisible(c: char) -> bool {
    matches!(c, '\u{ad}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}' | '\u{feff}')
}

/// Inspect a normalized view, never return or store that view as the document.
pub fn validate_text(text: &str) -> Result<()> {
    check(text).map_err(Reason::error)
}

/// An automatic contribution cannot publish customer details or a request
/// to keep the exchange private. Check decoded text and Markdown emphasis
/// as well as the literal input before selecting any part of the answer.
pub fn private_report(text: &str) -> bool {
    inspect_views(text, |view| {
        let lower = view
            .to_ascii_lowercase()
            .replace(['*', '_', '~', '\u{60}'], "");
        let lower = lower.split_whitespace().collect::<Vec<_>>().join(" ");
        if lower.trim_matches(|c: char| !c.is_alphabetic()) == "private"
            || [
                "confidential",
                "customer",
                "client name",
                "client information",
                "private session",
                "private chat",
                "private:",
                "private：",
                "internal only",
                "do not save",
                "do not record",
                "don't save",
                "don't record",
                "don’t save",
                "don’t record",
                "off the record",
                "고객",
                "의뢰인",
                "거래처",
                "기밀",
                "비공개",
                "개인정보",
                "개인 정보",
                "대외비",
                "저장하지",
                "기억하지",
                "기록하지",
            ]
            .iter()
            .any(|term| lower.contains(term))
        {
            return Err(Reason::Personal);
        }
        Ok(())
    })
    .is_err()
}

pub fn validate_learning(text: &str) -> Result<()> {
    validate_text(text)?;
    if private_report(text) {
        return Err(Reason::Personal.error());
    }
    Ok(())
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
    if text.contains(control) {
        return Err(Reason::InvalidText);
    }
    inspect_views(text, inspect)
}

fn control(c: char) -> bool {
    c.is_control() && !matches!(c, '\t' | '\r' | '\n')
}

fn strip(c: char) -> bool {
    invisible(c) || control(c)
}

fn normalized(text: &str) -> Cow<'_, str> {
    let mut plain = ComposingNormalizerBorrowed::new_nfkc().normalize(text);
    if plain.contains(strip) {
        plain.to_mut().retain(|c| !strip(c));
    }
    plain
}

// Check escaped forms too, before a proposal can go to the model. Markdown
// headings used to get an additional check on parsing but plain prose did not.
fn inspect_views(
    text: &str,
    mut visit: impl FnMut(&str) -> std::result::Result<(), Reason>,
) -> std::result::Result<(), Reason> {
    static ENTITY: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"&#(?:[xX][a-fA-F0-9]{1,6}|[0-9]{1,7});").unwrap());
    let mut plain = normalized(text);
    visit(&plain)?;
    for _ in 0..2 {
        if !plain.contains(['%', '&']) {
            break;
        }
        let decoded = percent_decode_str(&plain).decode_utf8_lossy();
        let decoded = ENTITY.replace_all(&decoded, |m: &Captures<'_>| {
            momo_base::web_peek::decode_entities(&m[0])
        });
        if decoded == plain {
            break;
        }
        let view = normalized(&decoded);
        visit(&view)?;
        plain = Cow::Owned(view.into_owned());
    }
    Ok(())
}

fn inspect(plain: &str) -> std::result::Result<(), Reason> {
    if ASSIGNMENT.is_match(plain)
        || CREDENTIAL.is_match(plain)
        || PRIVATE_KEY.is_match(plain)
        || INTERNAL.is_match(plain)
    {
        return Err(Reason::Secret);
    }
    if PROFILE.is_match(plain) {
        return Err(Reason::PrivatePath);
    }
    if PERSONAL.is_match(plain) {
        return Err(Reason::Personal);
    }
    let lines = plain.lines().map(str::to_owned).collect::<Vec<_>>();
    if momo_base::redact::secret_lines(&lines) != lines {
        return Err(Reason::Secret);
    }
    Ok(())
}
