//! Shell syntax and option checks shared by scoped turns, bot tools and the CLI's PreToolUse hook.
use serde::Deserialize;
use std::sync::OnceLock;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Policy {
    shell_metacharacters: String,
    shell_commands: Vec<ShellCommand>,
}

fn policy() -> &'static Policy {
    static POLICY: OnceLock<Policy> = OnceLock::new();
    POLICY.get_or_init(|| {
        serde_json::from_str(include_str!(
            "../../../../../../resources/gui-bridge/turn-scope-policy.json"
        ))
        .expect("turn scope shell policy")
    })
}

#[derive(Deserialize)]
pub(crate) struct ShellCommand {
    /// The words it starts with: for `git`, its safe global options, all of them before the subcommand.
    prefix: Vec<String>,
    /// Options it must hold in option position, before any `--` (a diff that runs no helper).
    requires: Vec<String>,
    /// The only options it may take before `--`, by whole name (git takes an unambiguous abbreviation, so a prefix of
    /// a refused one is never a near miss); one ending in `=` takes a value, inline after it.
    flags: Vec<String>,
    /// Such a value may also be the next word (`gh`'s flags), never one that starts with `-`. Unset (`git`): none of
    /// its options takes the next word, so a required option is never another's value.
    #[serde(default)]
    spaced: bool,
}

/// The words of a command line, or None when it holds a character a POSIX shell or `cmd.exe` gives a meaning
/// (`shellMetacharacters`, quoted or not) or an unclosed quote. Quotes only group words.
pub(crate) fn plain_words(command: &str) -> Option<Vec<String>> {
    // The tilde in an ordinary DOS short name (RUNNER~1) is literal, including in Git Bash.
    let bytes = command.as_bytes();
    if command.char_indices().any(|(i, c)| {
        let dos_tilde = c == '~'
            && i > 0
            && bytes[i - 1].is_ascii_alphanumeric()
            && bytes.get(i + 1).is_some_and(u8::is_ascii_digit);
        !dos_tilde && policy().shell_metacharacters.contains(c)
    }) {
        return None;
    }
    let mut words = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut chars = command.chars();
    while let Some(c) = chars.next() {
        match c {
            ' ' | '\t' => {
                if in_word {
                    words.push(std::mem::take(&mut word));
                    in_word = false;
                }
            }
            '\'' | '"' => {
                in_word = true;
                loop {
                    match chars.next()? {
                        inner if inner == c => break,
                        inner => word.push(inner),
                    }
                }
            }
            other => {
                in_word = true;
                word.push(other);
            }
        }
    }
    if in_word {
        words.push(word);
    }
    Some(words)
}

/// Used only to classify completed output. Permission checks still accept a
/// single command only. Splitting inside a quoted word leaves an unclosed
/// quote in its first segment, so plain_words rejects the whole chain.
pub(super) fn output_commands(command: &str) -> Option<Vec<Vec<String>>> {
    command
        .split("&&")
        .map(|part| {
            let part = part.trim_end_matches([' ', '\t']);
            let part = part
                .strip_suffix("2>&1")
                .filter(|cmd| cmd.ends_with([' ', '\t']))
                .unwrap_or(part);
            plain_words(part).filter(|words| !words.is_empty())
        })
        .collect()
}

/// Whether `command` is one of the policy's read-only commands: plain words and a listed start (git's safe global
/// options all before its subcommand); then only its own options before any `--`, each by its whole name, with every
/// required one among them.
pub fn read_only_command(command: &str) -> bool {
    plain_words(command).is_some_and(|words| matches_command(&words, &policy().shell_commands))
}

pub(crate) fn matches_command(words: &[String], commands: &[ShellCommand]) -> bool {
    let Some(listed) = commands
        .iter()
        .find(|listed| words.starts_with(&listed.prefix))
    else {
        return false;
    };
    let rest = &words[listed.prefix.len()..];
    // Options are what comes before `--`; after it, only paths.
    let options = &rest[..rest
        .iter()
        .position(|word| word == "--")
        .unwrap_or(rest.len())];
    if !listed
        .requires
        .iter()
        .all(|required| options.iter().any(|word| word == required))
    {
        return false;
    }
    let mut words = options.iter().peekable();
    while let Some(word) = words.next() {
        if !word.starts_with('-') || listed.flags.iter().any(|flag| flag == word) {
            continue;
        }
        if listed.flags.iter().any(|flag| {
            flag.ends_with('=') && word.len() > flag.len() && word.starts_with(flag.as_str())
        }) {
            continue;
        }
        let takes_value = listed
            .flags
            .iter()
            .any(|flag| flag.strip_suffix('=') == Some(word.as_str()));
        if listed.spaced && takes_value && words.next_if(|value| !value.starts_with('-')).is_some()
        {
            continue;
        }
        return false;
    }
    true
}
