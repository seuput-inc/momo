//! Which ignored paths of a worktree its own project can make again, from evidence the repository carries, never from
//! a folder's name alone (was `src/main/disk/regenerable.ts`; a hand-made `dist/` is the user's data). One rule table,
//! first match wins:
//!
//! - `cachedir-tag`: the directory holds a `CACHEDIR.TAG` with the Cache Directory Tagging signature;
//! - `lockfile-dependencies`: `node_modules/` beside a tracked `package.json` with a tracked lockfile at or above it;
//! - `node-cache`: the same project evidence, with an independent check of every cache file in `aside`;
//! - `python-bytecode`: `__pycache__/` holding only `.pyc` files;
//! - `build-tool-output`: the output directory of a build tool the package depends on and names in one of its
//!   scripts (or a `--outDir`-style flag a script passes), as that tool's config sets it;
//! - `momo-build`: Momo's build wrapper, subject to a full comparison with its output stamp in `aside`;
//! - `next-output`: a `.next…` folder (`distDir` is often computed: `.next-dev`, `.next-e2e`) of a package that depends
//!   on Next, holding a build manifest as Next itself writes it and, at its top, nothing Next does not write;
//! - `gitignore-build-section`: the tracked `.gitignore` line that ignores it sits under a comment saying it is build
//!   output, artifacts, generated files, a cache or dependencies.
//!
//! A pass nobody asked for (`Evidence::strict`, `facts::judge_artifacts`) counts less as proof: no `.gitignore` heading,
//! every folder of Next's by what is in it (`next-output`), and of a script only what one command says by itself
//! (`Evidence::commanded_outputs`).
//!
//! The TypeScript's regular expressions are matched by hand here, as JavaScript read them: `\s` is JavaScript's
//! white space (`is_js_space`), `\b` and `\w` are ASCII, `i` folds ASCII only. Tested against 273 scenarios captured
//! from the TypeScript (`regenerable-captured.json`).

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs::File;
use std::io;
use std::path::Path;

use serde::de::{self, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Serialize};

use super::tree::under;
use crate::fs::disk::{self, Kind};
use crate::fs::order::{is_js_space, js_trim};
use crate::server::Fault;

/// The rule that proves an entry regenerable, and what it read.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Regenerable {
    pub reason: String,
    pub evidence: String,
}

/// What the rules read beyond the tracked files and `check-ignore`: file text, the tag, a bytecode folder.
pub trait Source {
    /// `NotFound` only when nothing has the name: a file that is there and gives no text is another error.
    fn read_text(&self, relative: &str) -> io::Result<String>;
    fn cache_dir_tagged(&self, relative: &str) -> bool;
    fn build_input(&self, relative: &str) -> Option<String> {
        self.read_text(relative).ok()
    }
    /// Every file under the directory ends with `.pyc` (false past `BYTECODE_SCAN_LIMIT` entries).
    fn only_bytecode(&self, relative: &str) -> bool;
    /// The directory holds a manifest of a Next build or dev server and, at its top, only what Next writes.
    fn next_manifest(&self, _relative: &str) -> bool {
        false
    }
}

/// What the rules read of the worktree, gathered once.
pub struct Evidence<S> {
    /// Tracked files, relative and `/`-separated.
    pub tracked: HashSet<String>,
    /// `git check-ignore -v` per ignored path: the file and line of the pattern that ignores it.
    pub ignored_by: HashMap<String, (String, u64)>,
    pub source: S,
    /// What is proven goes without anybody having asked for it.
    pub strict: bool,
}

pub(super) const CACHEDIR_SIGNATURE: &[u8] = b"Signature: 8a477f597d28d172789f06886806bc55";
const LOCKFILES: [&str; 6] = [
    "bun.lock",
    "bun.lockb",
    "package-lock.json",
    "npm-shrinkwrap.json",
    "yarn.lock",
    "pnpm-lock.yaml",
];
/// The words a `.gitignore` comment uses for something a tool produces.
const BUILD_SECTION: [&str; 16] = [
    "build",
    "builds",
    "built",
    "output",
    "outputs",
    "artifact",
    "artifacts",
    "generated",
    "cache",
    "caches",
    "dependencies",
    "deps",
    "compiled",
    "bundle",
    "bundles",
    "dist",
];
const BYTECODE_SCAN_LIMIT: usize = 5000;
/// Where Next (checked in 13.5, 14.2, 15.3 and 16.0) writes its `build-manifest.json` below `distDir`: a build and,
/// before 16, a dev server at the top; Next 16's dev server in a folder of its own.
const NEXT_MANIFESTS: [&str; 2] = ["", "dev"];
/// What else those versions write at the top of `distDir`, besides `…-manifest.json`, `…-manifest.js` and `….nft.json`.
const NEXT_WRITES: [&str; 23] = [
    "BUILD_ID",
    "analyze",
    "build",
    "cache",
    "dev",
    "diagnostics",
    "export",
    "export-detail.json",
    "export-marker.json",
    "lock",
    "logs",
    "node_modules",
    "package.json",
    "required-server-files.js",
    "required-server-files.json",
    "server",
    "standalone",
    "static",
    "trace",
    "trace-build",
    "turbopack",
    "types",
    // The Finder's.
    ".DS_Store",
];
/// Options, without their dashes, that send a build's output or its project elsewhere: what the command writes is not
/// known then.
const ELSEWHERE: [&str; 12] = [
    "b",
    "c",
    "p",
    "r",
    "build",
    "config",
    "dir",
    "dist-dir",
    "project",
    "projectdir",
    "root",
    "rootdir",
];
/// Options, without their dashes, with which a tool shows something and builds nothing.
const NO_BUILD: [&str; 9] = [
    "noemit",
    "showconfig",
    "listfilesonly",
    "init",
    "all",
    "help",
    "h",
    "version",
    "v",
];
/// Options known to take the next word. After any other a word can be the folder to build.
const TAKES_A_WORD: [&str; 8] = [
    "--mode",
    "-m",
    "--base",
    "--logLevel",
    "-l",
    "--target",
    "-t",
    "--module",
];
/// What a Vite config that takes its settings from elsewhere holds.
const VITE_ELSEWHERE: [&str; 9] = [
    "...",
    "mergeConfig",
    "from './",
    "from \"./",
    "from '../",
    "from \"../",
    "require(",
    "import(",
    "Object.assign",
];
/// Frameworks whose `vite build` writes where they say, not into Vite's `dist`.
const INSIDE_VITE: [&str; 8] = [
    "@sveltejs/kit",
    "@remix-run/dev",
    "@react-router/dev",
    "@tanstack/react-start",
    "@tanstack/solid-start",
    "@solidjs/start",
    "@builder.io/qwik-city",
    "laravel-vite-plugin",
];

/// How a script invokes a tool's build: `first` (any of) then, when given, white space and `second` (any of).
/// `dash_before`: a `-` before the first word is allowed (`\b`), where `vite`'s rule refuses one (`(?<![\w-])`), so
/// `electron-vite build` is not `vite build`.
struct Invocation {
    first: &'static [&'static str],
    dash_before: bool,
    second: Option<&'static [&'static str]>,
}

/// Where a tool's config file sets its output.
#[derive(Clone, Copy)]
enum Config {
    /// `outDir: "…"` (any of `"'` and a backtick), key `\boutDir\b`.
    OutDir,
    /// A YAML line `output: …`, key `\boutput\s*:`.
    Output,
    /// tsconfig's `"outDir": "…"`, key `"outDir"`.
    JsonOutDir,
}

/// A build tool and the directories its build writes by default. `pkg` must be a dependency and its invocation one of
/// the package's scripts; a literal output in a config file replaces the default, and one set any other way leaves
/// the output unknown, so nothing of it counts.
struct Tool {
    pkg: &'static str,
    build: Invocation,
    /// `tsc` without `--noEmit` before the end of its command.
    tsc: bool,
    outputs: &'static [&'static str],
    config: Option<(Config, &'static [&'static str])>,
}

const VITE_CONFIGS: &[&str] = &[
    "vite.config.ts",
    "vite.config.js",
    "vite.config.mjs",
    "vite.config.mts",
];

const BUILD_TOOLS: [Tool; 10] = [
    Tool {
        pkg: "electron-vite",
        build: Invocation {
            first: &["electron-vite"],
            dash_before: true,
            second: Some(&["build"]),
        },
        tsc: false,
        outputs: &["out"],
        config: Some((
            Config::OutDir,
            &[
                "electron.vite.config.ts",
                "electron.vite.config.js",
                "electron.vite.config.mjs",
            ],
        )),
    },
    Tool {
        pkg: "vite",
        build: Invocation {
            first: &["vite"],
            dash_before: false,
            second: Some(&["build"]),
        },
        tsc: false,
        outputs: &["dist"],
        config: Some((Config::OutDir, VITE_CONFIGS)),
    },
    Tool {
        pkg: "electron-builder",
        build: Invocation {
            first: &["electron-builder"],
            dash_before: true,
            second: None,
        },
        tsc: false,
        outputs: &["dist"],
        config: Some((
            Config::Output,
            &["electron-builder.yml", "electron-builder.yaml"],
        )),
    },
    Tool {
        pkg: "next",
        build: Invocation {
            first: &["next"],
            dash_before: true,
            second: Some(&["build"]),
        },
        tsc: false,
        outputs: &[".next"],
        config: None,
    },
    Tool {
        pkg: "next",
        build: Invocation {
            first: &["next"],
            dash_before: true,
            second: Some(&["export"]),
        },
        tsc: false,
        outputs: &["out"],
        config: None,
    },
    // `\bnuxi?\s+…`: `nux` or `nuxi`, so `nuxt build` is no invocation (as the TypeScript read it).
    Tool {
        pkg: "nuxt",
        build: Invocation {
            first: &["nuxi", "nux"],
            dash_before: true,
            second: Some(&["build", "generate"]),
        },
        tsc: false,
        outputs: &[".nuxt", ".output"],
        config: None,
    },
    Tool {
        pkg: "astro",
        build: Invocation {
            first: &["astro"],
            dash_before: true,
            second: Some(&["build"]),
        },
        tsc: false,
        outputs: &["dist", ".astro"],
        config: None,
    },
    Tool {
        pkg: "@sveltejs/kit",
        build: Invocation {
            first: &["vite"],
            dash_before: false,
            second: Some(&["build"]),
        },
        tsc: false,
        outputs: &[".svelte-kit"],
        config: None,
    },
    Tool {
        pkg: "parcel",
        build: Invocation {
            first: &["parcel"],
            dash_before: true,
            second: Some(&["build"]),
        },
        tsc: false,
        outputs: &["dist", ".parcel-cache"],
        config: None,
    },
    Tool {
        pkg: "typescript",
        build: Invocation {
            first: &["tsc"],
            dash_before: true,
            second: None,
        },
        tsc: true,
        outputs: &[],
        config: Some((
            Config::JsonOutDir,
            &["tsconfig.json", "tsconfig.build.json"],
        )),
    },
];

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn before(text: &str, at: usize) -> Option<char> {
    text[..at].chars().next_back()
}

fn after(text: &str, at: usize) -> Option<char> {
    text[at..].chars().next()
}

/// `\b` at `at` where the word side is after it.
fn word_starts(text: &str, at: usize) -> bool {
    before(text, at).is_none_or(|c| !is_word(c))
}

/// `\b` at `at` where the word side is before it.
fn word_ends(text: &str, at: usize) -> bool {
    after(text, at).is_none_or(|c| !is_word(c))
}

/// `\s*` from `at`.
fn spaces(text: &str, at: usize) -> usize {
    at + text[at..]
        .chars()
        .take_while(|c| is_js_space(*c))
        .map(char::len_utf8)
        .sum::<usize>()
}

/// One of `words` at `at`, the longest first as an alternation with an optional letter reads.
fn word_at(text: &str, at: usize, words: &[&str]) -> Option<usize> {
    words
        .iter()
        .find(|word| text[at..].starts_with(**word))
        .map(|word| at + word.len())
}

impl Tool {
    /// The tool's `build` pattern `.test`s the joined scripts.
    fn invoked(&self, scripts: &str) -> bool {
        let invocation = &self.build;
        invocation.first.iter().any(|first| {
            scripts.match_indices(first).any(|(at, _)| {
                let starts = match before(scripts, at) {
                    None => true,
                    Some(c) => !is_word(c) && (invocation.dash_before || c != '-'),
                };
                let Some(end) = word_at(scripts, at, invocation.first).filter(|_| starts) else {
                    return false;
                };
                let end = match invocation.second {
                    None => end,
                    Some(second) => {
                        let gap = spaces(scripts, end);
                        if gap == end {
                            return false;
                        }
                        match word_at(scripts, gap, second) {
                            Some(end) => end,
                            None => return false,
                        }
                    }
                };
                if !word_ends(scripts, end) {
                    return false;
                }
                // `(?![^\n&|;]*--noEmit)`: `--noEmit` before the end of this command.
                !self.tsc
                    || !scripts[end..]
                        .split(['\n', '&', '|', ';'])
                        .next()
                        .is_some_and(|command| command.contains("--noEmit"))
            })
        })
    }
}

impl Config {
    /// The literal output the file sets (the pattern's first match).
    fn value(self, text: &str) -> Option<&str> {
        match self {
            Config::OutDir => text.match_indices("outDir").find_map(|(at, word)| {
                if !word_starts(text, at) {
                    return None;
                }
                quoted(
                    text,
                    at + word.len(),
                    &['"', '\'', '`'],
                    &['"', '\'', '`', '$'],
                    true,
                )
            }),
            Config::JsonOutDir => text
                .match_indices("\"outDir\"")
                .find_map(|(at, word)| quoted(text, at + word.len(), &['"'], &['"', '$'], true)),
            Config::Output => {
                let starts = std::iter::once(0).chain(
                    text.char_indices()
                        .filter(|(_, c)| matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}'))
                        .map(|(at, c)| at + c.len_utf8()),
                );
                starts.into_iter().find_map(|line| {
                    let at = spaces(text, line);
                    text[at..].starts_with("output").then_some(())?;
                    let value = quoted(
                        text,
                        at + "output".len(),
                        &['"', '\''],
                        &['"', '\'', '#', '$'],
                        false,
                    )?;
                    Some(value)
                })
            }
        }
    }

    /// Whether the file names the output setting at all.
    fn names_key(self, text: &str) -> bool {
        match self {
            Config::OutDir => text
                .match_indices("outDir")
                .any(|(at, word)| word_starts(text, at) && word_ends(text, at + word.len())),
            Config::Output => text.match_indices("output").any(|(at, word)| {
                word_starts(text, at) && after(text, spaces(text, at + word.len())) == Some(':')
            }),
            Config::JsonOutDir => text.contains("\"outDir\""),
        }
    }
}

/// The part a pass nobody asked for reads (`Evidence::commanded_outputs`).
impl Tool {
    /// The arguments of `command` when this tool is the program it runs. Only the tools whose config is read
    /// (`Evidence::settled`); Next's folders are known by what is in them (`Source::next_manifest`).
    fn run_by<'a>(&self, command: &'a [String]) -> Option<&'a [String]> {
        self.config?;
        let is = |word: Option<&String>, words: &[&str]| {
            word.is_some_and(|word| words.contains(&word.as_str()))
        };
        if !is(command.first(), self.build.first) {
            return None;
        }
        match self.build.second {
            None => Some(&command[1..]),
            Some(second) => is(command.get(1), second).then(|| &command[2..]),
        }
    }

    /// The `--outDir` of its arguments, if any. None when it writes nowhere or it is not certain where.
    fn written_by(&self, arguments: &[String]) -> Option<Option<String>> {
        let mut out = None;
        let mut words = arguments.iter().peekable();
        while let Some(word) = words.next() {
            if !word.starts_with('-') || word == "--" {
                return None;
            }
            let (name, value) = match word.split_once('=') {
                Some((name, value)) => (name, Some(value.to_owned())),
                None => (word.as_str(), None),
            };
            let option = name.trim_start_matches('-').to_ascii_lowercase();
            let kind = option.split('.').next().unwrap_or_default();
            if ELSEWHERE.contains(&kind) || NO_BUILD.contains(&kind) {
                return None;
            }
            let next = words.next_if(|next| {
                value.is_none()
                    && !next.starts_with('-')
                    && (matches!(option.as_str(), "outdir" | "out-dir")
                        || TAKES_A_WORD.contains(&name))
            });
            if matches!(option.as_str(), "outdir" | "out-dir") {
                let known = match self.config {
                    Some((Config::OutDir, _)) => true,
                    Some((Config::JsonOutDir, _)) => option == "outdir",
                    _ => false,
                };
                if !known || out.is_some() {
                    return None;
                }
                out = Some(value.or_else(|| next.cloned())?);
            }
        }
        Some(out)
    }
}

/// The commands of a script, each its program and arguments, without the variables set before it. None at anything a
/// shell reads as more than words: a variable, pattern, substitution, group, redirection, escape or an open quote.
fn shell_commands(script: &str) -> Option<Vec<Vec<String>>> {
    let mut commands = vec![Vec::new()];
    let mut word: Option<String> = None;
    let mut quote = None;
    for c in script.chars() {
        if matches!(c, '$' | '`' | '%' | '\\' | '!') {
            return None;
        }
        if quote.is_some() {
            if quote == Some(c) {
                quote = None;
            } else {
                word.get_or_insert_default().push(c);
            }
            continue;
        }
        match c {
            '"' | '\'' => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            '*' | '?' | '[' | ']' | '{' | '}' | '(' | ')' | '<' | '>' | '#' | '~' | '^' => {
                return None;
            }
            '\n' | '&' | '|' | ';' => {
                commands.last_mut()?.extend(word.take());
                commands.push(Vec::new());
            }
            ' ' | '\t' | '\r' => commands.last_mut()?.extend(word.take()),
            c => word.get_or_insert_default().push(c),
        }
    }
    if quote.is_some() {
        return None;
    }
    commands.last_mut()?.extend(word);
    for command in &mut commands {
        let sets = |word: &String| {
            word.split_once('=')
                .is_some_and(|(name, _)| !name.is_empty() && name.chars().all(is_word))
        };
        let program = command.iter().take_while(|word| sets(word)).count();
        command.drain(..program);
    }
    commands.retain(|command| !command.is_empty());
    Some(commands)
}

/// Where `word` stands whole in `text`.
fn words<'a>(text: &'a str, word: &'a str) -> impl Iterator<Item = usize> + 'a {
    text.match_indices(word).filter_map(move |(at, _)| {
        (word_starts(text, at) && word_ends(text, at + word.len())).then_some(at)
    })
}

impl Config {
    /// The value of the setting whose name is at `at`: plain text, whole, and not commented out.
    fn plain_value(self, text: &str, at: usize) -> Option<&str> {
        let line = text[..at].rfind('\n').map_or(0, |end| end + 1);
        let (head, name) = (
            &text[line..at],
            if matches!(self, Config::Output) {
                "output"
            } else {
                "outDir"
            },
        );
        let mut rest = &text[at + name.len()..];
        if matches!(self, Config::Output) {
            if !head.trim().is_empty() {
                return None;
            }
            let value = rest.trim_start_matches(' ').strip_prefix(':')?;
            let value = value.lines().next()?.trim();
            let bare = ['"', '\'']
                .into_iter()
                .find_map(|quote| value.strip_prefix(quote)?.strip_suffix(quote))
                .unwrap_or(value);
            let plain = !bare.is_empty()
                && !bare.contains(['"', '\'', '#', '$', '\\', '{', '[', '&', '*', '|', '>', ':']);
            return plain.then_some(bare);
        }
        let open = text[..at].rfind("/*") > text[..at].rfind("*/");
        if open || head.contains("//") {
            return None;
        }
        if matches!(self, Config::JsonOutDir) {
            rest = head
                .ends_with('"')
                .then(|| rest.strip_prefix('"'))
                .flatten()?;
        }
        let value = rest.trim_start().strip_prefix(':')?.trim_start();
        let quote = value
            .chars()
            .next()
            .filter(|c| matches!(c, '"' | '\'' | '`'))?;
        let (value, after) = value[1..].split_once(quote)?;
        let ends = after.trim_start_matches([' ', '\t', '\r']);
        let whole = ends.is_empty() || ends.starts_with([',', '}', '\n']);
        (whole && !value.is_empty() && !value.contains(['\\', '$', '\n'])).then_some(value)
    }
}

/// `\s*:\s*` then the value from `at`: an opening quote (one of `opening`; optional unless `closed`), a run of no
/// `stop` and no white space when `closed` is false, and when `closed` a closing quote of `opening`.
fn quoted<'a>(
    text: &'a str,
    at: usize,
    opening: &[char],
    stop: &[char],
    closed: bool,
) -> Option<&'a str> {
    let at = spaces(text, at);
    if after(text, at) != Some(':') {
        return None;
    }
    let mut at = spaces(text, at + 1);
    match after(text, at) {
        Some(c) if opening.contains(&c) => at += c.len_utf8(),
        _ if closed => return None,
        _ => {}
    }
    let run: usize = text[at..]
        .chars()
        .take_while(|c| !stop.contains(c) && (closed || !is_js_space(*c)))
        .map(char::len_utf8)
        .sum();
    if run == 0 {
        return None;
    }
    if closed && !after(text, at + run).is_some_and(|c| opening.contains(&c)) {
        return None;
    }
    Some(&text[at..at + run])
}

/// `/--out-?dir(?:=|\s+)["']?([^\s"'&|;]+)/gi`: each match, whole and its directory.
fn out_flags(scripts: &str) -> Vec<(&str, &str)> {
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(offset) = scripts[from..].find("--") {
        let start = from + offset;
        match out_flag(scripts, start) {
            Some(end_and_value) => {
                found.push((&scripts[start..end_and_value.0], end_and_value.1));
                from = end_and_value.0;
            }
            None => from = start + 1,
        }
    }
    found
}

fn out_flag(text: &str, start: usize) -> Option<(usize, &str)> {
    let ci = |at: usize, word: &str| {
        text.get(at..at + word.len())
            .is_some_and(|found| found.eq_ignore_ascii_case(word))
            .then_some(at + word.len())
    };
    let mut at = ci(start + 2, "out")?;
    if text[at..].starts_with('-') && ci(at + 1, "dir").is_some() {
        at += 1;
    }
    at = ci(at, "dir")?;
    if text[at..].starts_with('=') {
        at += 1;
    } else {
        let gap = spaces(text, at);
        if gap == at {
            return None;
        }
        at = gap;
    }
    if matches!(after(text, at), Some('"' | '\'')) {
        at += 1;
    }
    let run: usize = text[at..]
        .chars()
        .take_while(|c| !is_js_space(*c) && !matches!(c, '"' | '\'' | '&' | '|' | ';'))
        .map(char::len_utf8)
        .sum();
    (run > 0).then(|| (at + run, &text[at..at + run]))
}

/// node's `path.posix.dirname`.
fn dirname(path: &str) -> &str {
    let bytes = path.as_bytes();
    if bytes.is_empty() {
        return ".";
    }
    let rooted = bytes[0] == b'/';
    let mut end = None;
    let mut matched_slash = true;
    for index in (1..bytes.len()).rev() {
        if bytes[index] == b'/' {
            if !matched_slash {
                end = Some(index);
                break;
            }
        } else {
            matched_slash = false;
        }
    }
    match end {
        None if rooted => "/",
        None => ".",
        Some(1) if rooted => "//",
        Some(end) => &path[..end],
    }
}

/// node's `path.posix.basename` without an extension.
fn basename(path: &str) -> &str {
    let bytes = path.as_bytes();
    let mut start = 0;
    let mut end = None;
    let mut matched_slash = true;
    for index in (0..bytes.len()).rev() {
        if bytes[index] == b'/' {
            if !matched_slash {
                start = index + 1;
                break;
            }
        } else if end.is_none() {
            matched_slash = false;
            end = Some(index + 1);
        }
    }
    end.map_or("", |end| &path[start..end])
}

/// node's `path.posix.normalize`.
fn normalize(path: &str) -> String {
    if path.is_empty() {
        return ".".into();
    }
    let rooted = path.starts_with('/');
    let trailing = path.ends_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|last| *last != "..") {
                    parts.pop();
                } else if !rooted {
                    parts.push("..");
                }
            }
            part => parts.push(part),
        }
    }
    let mut out = parts.join("/");
    if out.is_empty() {
        return if rooted {
            "/".into()
        } else if trailing {
            "./".into()
        } else {
            ".".into()
        };
    }
    if trailing {
        out.push('/');
    }
    if rooted { format!("/{out}") } else { out }
}

pub(super) fn momo_cache_entry(entry: &str) -> bool {
    matches!(entry, ".cache/out-snapshots" | ".cache/momo-bin")
}

pub(super) fn node_cache_entry(entry: &str) -> bool {
    Path::new(entry).ends_with("node_modules/.cache")
}

fn trim_dir(relative: &str) -> &str {
    relative.trim_end_matches('/')
}

fn parent_of(relative: &str) -> &str {
    match dirname(trim_dir(relative)) {
        "." => "",
        parent => parent,
    }
}

fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_owned()
    } else {
        format!("{dir}/{name}")
    }
}

/// `normalizeOut`: a leading `./` dropped, normalized, trailing slashes dropped.
fn normalize_out(value: &str) -> String {
    normalize(value.strip_prefix("./").unwrap_or(value))
        .trim_end_matches('/')
        .to_owned()
}

/// A tracked lockfile in `dir` or a folder above it inside the worktree.
fn lockfile_for(dir: &str, tracked: &HashSet<String>) -> Option<String> {
    let mut current = dir;
    loop {
        for name in LOCKFILES {
            let candidate = join(current, name);
            if tracked.contains(&candidate) {
                return Some(candidate);
            }
        }
        if current.is_empty() {
            return None;
        }
        current = parent_of(current);
    }
}

/// `Object.values(manifest.scripts ?? {})` filtered to strings, in JavaScript's property order: integer-like keys
/// ascending first, then the rest as first written (a repeated key keeps its first place and its last value).
#[derive(Default)]
struct Scripts(Vec<String>);

impl<'de> Deserialize<'de> for Scripts {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Scripts, D::Error> {
        struct ScriptsVisitor;
        impl<'de> Visitor<'de> for ScriptsVisitor {
            type Value = Scripts;
            fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                formatter.write_str("any JSON value")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Scripts, A::Error> {
                let mut entries: Vec<(String, serde_json::Value)> = Vec::new();
                while let Some((key, value)) = map.next_entry::<String, serde_json::Value>()? {
                    match entries.iter_mut().find(|(seen, _)| *seen == key) {
                        Some(entry) => entry.1 = value,
                        None => entries.push((key, value)),
                    }
                }
                let (mut indexed, named): (Vec<_>, Vec<_>) = entries
                    .into_iter()
                    .partition(|(key, _)| array_index(key).is_some());
                indexed.sort_by_key(|(key, _)| array_index(key));
                Ok(Scripts(
                    indexed
                        .into_iter()
                        .chain(named)
                        .filter_map(|(_, value)| match value {
                            serde_json::Value::String(text) => Some(text),
                            _ => None,
                        })
                        .collect(),
                ))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Scripts, A::Error> {
                let mut values = Vec::new();
                while let Some(value) = seq.next_element::<serde_json::Value>()? {
                    if let serde_json::Value::String(text) = value {
                        values.push(text);
                    }
                }
                Ok(Scripts(values))
            }
            fn visit_str<E: de::Error>(self, text: &str) -> Result<Scripts, E> {
                Ok(Scripts(text.chars().map(String::from).collect()))
            }
            fn visit_bool<E: de::Error>(self, _: bool) -> Result<Scripts, E> {
                Ok(Scripts::default())
            }
            fn visit_i64<E: de::Error>(self, _: i64) -> Result<Scripts, E> {
                Ok(Scripts::default())
            }
            fn visit_u64<E: de::Error>(self, _: u64) -> Result<Scripts, E> {
                Ok(Scripts::default())
            }
            fn visit_f64<E: de::Error>(self, _: f64) -> Result<Scripts, E> {
                Ok(Scripts::default())
            }
            fn visit_unit<E: de::Error>(self) -> Result<Scripts, E> {
                Ok(Scripts::default())
            }
        }
        deserializer.deserialize_any(ScriptsVisitor)
    }
}

/// A canonical array index (`"0"`, `"12"`, below 2^32 − 1): JavaScript lists such keys first.
fn array_index(key: &str) -> Option<u32> {
    if key.is_empty()
        || (key.len() > 1 && key.starts_with('0'))
        || !key.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    key.parse::<u32>().ok().filter(|index| *index < u32::MAX)
}

/// `Object.keys(deps ?? {})` of an object; any other value has no package name among its keys.
#[derive(Default)]
struct Keys(Vec<String>);

impl<'de> Deserialize<'de> for Keys {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Keys, D::Error> {
        struct KeysVisitor;
        impl<'de> Visitor<'de> for KeysVisitor {
            type Value = Keys;
            fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                formatter.write_str("any JSON value")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Keys, A::Error> {
                let mut keys = Vec::new();
                while let Some((key, _)) = map.next_entry::<String, IgnoredAny>()? {
                    keys.push(key);
                }
                Ok(Keys(keys))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Keys, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(Keys::default())
            }
            fn visit_str<E: de::Error>(self, _: &str) -> Result<Keys, E> {
                Ok(Keys::default())
            }
            fn visit_bool<E: de::Error>(self, _: bool) -> Result<Keys, E> {
                Ok(Keys::default())
            }
            fn visit_i64<E: de::Error>(self, _: i64) -> Result<Keys, E> {
                Ok(Keys::default())
            }
            fn visit_u64<E: de::Error>(self, _: u64) -> Result<Keys, E> {
                Ok(Keys::default())
            }
            fn visit_f64<E: de::Error>(self, _: f64) -> Result<Keys, E> {
                Ok(Keys::default())
            }
            fn visit_unit<E: de::Error>(self) -> Result<Keys, E> {
                Ok(Keys::default())
            }
        }
        deserializer.deserialize_any(KeysVisitor)
    }
}

/// A `package.json` as `JSON.parse` gives it to the rules: `null` (which the TypeScript threw on), an object's
/// scripts and dependency names, or anything else (no scripts).
enum Manifest {
    Null,
    Object {
        scripts: Scripts,
        deps: HashSet<String>,
    },
    Other,
}

impl<'de> Deserialize<'de> for Manifest {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Manifest, D::Error> {
        struct ManifestVisitor;
        impl<'de> Visitor<'de> for ManifestVisitor {
            type Value = Manifest;
            fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                formatter.write_str("any JSON value")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Manifest, A::Error> {
                let mut scripts = Scripts::default();
                let (mut dependencies, mut dev) = (Keys::default(), Keys::default());
                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "scripts" => scripts = map.next_value()?,
                        "dependencies" => dependencies = map.next_value()?,
                        "devDependencies" => dev = map.next_value()?,
                        _ => {
                            map.next_value::<IgnoredAny>()?;
                        }
                    }
                }
                Ok(Manifest::Object {
                    scripts,
                    deps: dependencies.0.into_iter().chain(dev.0).collect(),
                })
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Manifest, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(Manifest::Other)
            }
            fn visit_str<E: de::Error>(self, _: &str) -> Result<Manifest, E> {
                Ok(Manifest::Other)
            }
            fn visit_bool<E: de::Error>(self, _: bool) -> Result<Manifest, E> {
                Ok(Manifest::Other)
            }
            fn visit_i64<E: de::Error>(self, _: i64) -> Result<Manifest, E> {
                Ok(Manifest::Other)
            }
            fn visit_u64<E: de::Error>(self, _: u64) -> Result<Manifest, E> {
                Ok(Manifest::Other)
            }
            fn visit_f64<E: de::Error>(self, _: f64) -> Result<Manifest, E> {
                Ok(Manifest::Other)
            }
            fn visit_unit<E: de::Error>(self) -> Result<Manifest, E> {
                Ok(Manifest::Null)
            }
        }
        deserializer.deserialize_any(ManifestVisitor)
    }
}

/// Insertion-ordered output → evidence, a repeated key keeping its place and taking the new evidence (a `Map`).
type Outputs = Vec<(String, String)>;

fn set(outputs: &mut Outputs, key: String, evidence: String) {
    match outputs.iter_mut().find(|(seen, _)| *seen == key) {
        Some(entry) => entry.1 = evidence,
        None => outputs.push((key, evidence)),
    }
}

impl<S: Source> Evidence<S> {
    /// Presence in the index alone does not show that a build can still be reproduced.
    fn momo_build(&self, action: &str, script: &str, also: &[&str]) -> bool {
        self.tracked.contains("package.json")
            && [script]
                .into_iter()
                .chain(also.iter().copied())
                .all(|file| self.tracked.contains(file) && self.source.build_input(file).is_some())
            && self
                .source
                .build_input("package.json")
                .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
                .is_some_and(|pkg| {
                    pkg["name"] == "momo" && pkg["scripts"][action] == format!("bun {script}")
                })
    }

    /// Whether the tracked `package.json` at `manifest_path` names `pkg` among its dependencies.
    fn depends_on(&self, manifest_path: &str, pkg: &str) -> bool {
        self.source
            .read_text(manifest_path)
            .ok()
            .and_then(|text| serde_json::from_str::<Manifest>(&text).ok())
            .is_some_and(
                |manifest| matches!(manifest, Manifest::Object { deps, .. } if deps.contains(pkg)),
            )
    }

    /// The directories (relative to the package at `dir`) the package's own build makes, with the evidence.
    fn declared_outputs(&self, dir: &str) -> Result<Outputs, Fault> {
        let mut outputs = Outputs::new();
        let manifest_path = join(dir, "package.json");
        if !self.tracked.contains(&manifest_path) {
            return Ok(outputs);
        }
        let Some(text) = self
            .source
            .read_text(&manifest_path)
            .ok()
            .filter(|text| !text.is_empty())
        else {
            return Ok(outputs);
        };
        let (scripts, deps) = match serde_json::from_str::<Manifest>(&text) {
            Ok(Manifest::Object { scripts, deps }) => (scripts.0.join("\n"), deps),
            Ok(Manifest::Null) => {
                return Err(Fault::new(
                    "type_error",
                    "Cannot read properties of null (reading 'scripts')",
                ));
            }
            Ok(Manifest::Other) => (String::new(), HashSet::new()),
            Err(_) => return Ok(outputs),
        };
        for (whole, value) in out_flags(&scripts) {
            let out = normalize_out(value);
            if !out.is_empty() && !out.starts_with("..") {
                set(
                    &mut outputs,
                    out,
                    format!("{manifest_path} script passes {}", js_trim(whole)),
                );
            }
        }
        for tool in &BUILD_TOOLS {
            if !deps.contains(tool.pkg) || !tool.invoked(&scripts) {
                continue;
            }
            let (configured, unknown) = self.configured(tool, dir);
            let decided = configured.as_ref().is_some_and(|(out, _)| !out.is_empty());
            if let Some((out, why)) = configured {
                set(&mut outputs, out, why);
            }
            if decided || unknown {
                continue;
            }
            for out in tool.outputs {
                set(
                    &mut outputs,
                    (*out).to_owned(),
                    format!("{} in {manifest_path}, built by its scripts", tool.pkg),
                );
            }
        }
        Ok(outputs)
    }

    /// The literal output the tool's tracked config sets, with the evidence, and whether one sets it any other way.
    fn configured(&self, tool: &Tool, dir: &str) -> (Option<(String, String)>, bool) {
        let mut unknown = false;
        let (config, files) = match tool.config {
            Some((config, files)) => (config, files),
            None => return (None, false),
        };
        for file in files {
            let config_path = join(dir, file);
            if !self.tracked.contains(&config_path) {
                continue;
            }
            let text = self.source.read_text(&config_path).unwrap_or_default();
            if let Some(value) = config.value(&text) {
                let why = format!("{config_path} sets {}'s output to {value}", tool.pkg);
                return (Some((normalize_out(value), why)), unknown);
            }
            unknown |= config.names_key(&text);
        }
        (None, unknown)
    }

    /// `declared_outputs` for a pass nobody asked for: what a build tool the package depends on writes, read from the
    /// one command that runs it. Anything read with a doubt proves nothing: a script `shell_commands` cannot split or
    /// that changes folder, a tool that is not the program of its command, an argument that is no known option
    /// (`written_by`) and a config that does not say in plain words where it writes (`settled`).
    fn commanded_outputs(&self, dir: &str) -> Outputs {
        let mut outputs = Outputs::new();
        let manifest_path = join(dir, "package.json");
        let text = self
            .tracked
            .contains(&manifest_path)
            .then(|| self.source.read_text(&manifest_path).ok())
            .flatten()
            .unwrap_or_default();
        let Ok(Manifest::Object { scripts, deps }) = serde_json::from_str(&text) else {
            return outputs;
        };
        for script in &scripts.0 {
            let Some(commands) = shell_commands(script) else {
                continue;
            };
            if commands
                .iter()
                .any(|command| matches!(command[0].as_str(), "cd" | "pushd" | "popd" | "chdir"))
            {
                continue;
            }
            for command in &commands {
                for tool in BUILD_TOOLS.iter().filter(|tool| deps.contains(tool.pkg)) {
                    let Some(arguments) = tool.run_by(command) else {
                        continue;
                    };
                    let Some(flag) = tool.written_by(arguments) else {
                        continue;
                    };
                    let Some(set_there) = self.settled(tool, dir, &text) else {
                        continue;
                    };
                    let (out, why) = match (flag, set_there) {
                        (Some(out), _) => {
                            let why =
                                format!("{manifest_path} builds {} with --outDir {out}", tool.pkg);
                            (out, why)
                        }
                        (None, Some(set_there)) => set_there,
                        // Another tool that runs inside the build says where it writes.
                        (None, None) if INSIDE_VITE.iter().any(|pkg| deps.contains(*pkg)) => {
                            continue;
                        }
                        (None, None) => {
                            for out in tool.outputs {
                                let why = format!(
                                    "{} in {manifest_path}, built by its scripts",
                                    tool.pkg
                                );
                                set(&mut outputs, (*out).to_owned(), why);
                            }
                            continue;
                        }
                    };
                    set(&mut outputs, normalize_out(&out), why);
                }
            }
        }
        outputs.retain(|(out, _)| {
            !matches!(out.as_str(), "" | ".") && !out.starts_with("..") && !out.starts_with('/')
        });
        outputs
    }

    /// Where the config of a tool `commanded_outputs` reads says it writes, with the evidence; the inner none: it does
    /// not say, so the tool's default. None when that is not certain: a config that cannot be read, one git does not
    /// track or beside another one, a project `root` of its own, values taken from elsewhere, or an output that is no plain text.
    fn settled(&self, tool: &Tool, dir: &str, manifest: &str) -> Option<Option<(String, String)>> {
        let (config, files) = tool.config?;
        let present: Vec<String> = match config {
            Config::OutDir => {
                let stem = files[0].strip_suffix("ts")?;
                let kinds = ["ts", "js", "mjs", "mts", "cjs", "cts"].iter();
                kinds.map(|kind| format!("{stem}{kind}")).collect()
            }
            Config::Output => [
                "yml", "yaml", "json", "json5", "toml", "js", "cjs", "mjs", "ts",
            ]
            .iter()
            .map(|kind| format!("electron-builder.{kind}"))
            .collect(),
            // `tsc` by itself reads this one.
            Config::JsonOutDir => vec![files[0].to_owned()],
        };
        let mut first = None;
        for path in present.iter().map(|file| join(dir, file)) {
            match self.source.read_text(&path) {
                Ok(_) if first.is_some() => return None,
                Ok(text) => first = Some((text, path)),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(_) => return None,
            }
        }
        if matches!(config, Config::Output) {
            let inline = serde_json::from_str::<serde_json::Value>(manifest).ok()?;
            if !inline["build"].is_null() || first.is_none() {
                return None;
            }
        }
        let Some((text, path)) = first else {
            return Some(None);
        };
        if !self.tracked.contains(&path) {
            return None;
        }
        let elsewhere: &[&str] = match config {
            Config::OutDir => &VITE_ELSEWHERE,
            Config::Output if !path.ends_with(".yml") && !path.ends_with(".yaml") => return None,
            Config::Output => &["extends", "<<"],
            Config::JsonOutDir => &["\"noEmit\""],
        };
        let moved = matches!(config, Config::OutDir) && words(&text, "root").next().is_some();
        if moved || elsewhere.iter().any(|mark| text.contains(mark)) {
            return None;
        }
        let mut keys = words(
            &text,
            if matches!(config, Config::Output) {
                "output"
            } else {
                "outDir"
            },
        );
        let Some(at) = keys.next() else {
            return Some(None);
        };
        if keys.next().is_some() {
            return None;
        }
        let out = config.plain_value(&text, at)?;
        let why = format!("{path} sets {}'s output to {out}", tool.pkg);
        Some(Some((out.to_owned(), why)))
    }

    /// Each ignored entry with the first rule that proves it regenerable, or none.
    pub fn classify(&self, entries: &[String]) -> Result<Vec<Option<Regenerable>>, Fault> {
        let mut packages: HashMap<String, Outputs> = HashMap::new();
        entries
            .iter()
            .map(|entry| self.rules(entry, &mut packages))
            .collect()
    }

    fn rules(
        &self,
        entry: &str,
        packages: &mut HashMap<String, Outputs>,
    ) -> Result<Option<Regenerable>, Fault> {
        let found = |reason: &str, evidence: String| {
            Ok(Some(Regenerable {
                reason: reason.to_owned(),
                evidence,
            }))
        };
        let folder = entry.ends_with('/');
        let target = trim_dir(entry);
        let name = basename(target);
        // Never infer ownership of this whole container or of a sibling
        // from a cache tag. Both outputs have their own receipt in aside.
        if self.strict && (target == ".cache" || target.starts_with(".cache/")) {
            if folder && momo_cache_entry(target) {
                let (action, script, also): (_, _, &[&str]) = if target == ".cache/momo-bin" {
                    ("build:native", "scripts/build-native.ts", &[])
                } else {
                    (
                        "build",
                        "scripts/build-cache.ts",
                        &["electron.vite.config.ts", "scripts/out-snapshot.ts"],
                    )
                };
                if self.momo_build(action, script, also) {
                    return found("momo-cache", script.to_owned());
                }
            }
            return Ok(None);
        }
        // Git can list this child on its own, even beside tracked or
        // modified dependencies. Never use the parent's install receipt
        // or a bare tag to authorize a cache in an unknown package.
        if self.strict && node_cache_entry(target) {
            let dir = parent_of(parent_of(target));
            if folder
                && self.tracked.contains(&join(dir, "package.json"))
                && let Some(lockfile) = lockfile_for(dir, &self.tracked)
            {
                return found("node-cache", lockfile);
            }
            return Ok(None);
        }
        if folder && self.source.cache_dir_tagged(target) {
            return found("cachedir-tag", format!("{target}/CACHEDIR.TAG"));
        }
        if folder && name == "node_modules" {
            let dir = parent_of(entry);
            if self.tracked.contains(&join(dir, "package.json"))
                && let Some(lockfile) = lockfile_for(dir, &self.tracked)
            {
                return found("lockfile-dependencies", lockfile);
            }
        }
        if folder && name == "__pycache__" && self.source.only_bytecode(target) {
            return found("python-bytecode", format!("{target} holds only .pyc files"));
        }
        // Momo runs electron-vite from a script. Only the cache sweep verifies the stamp against every file.
        if self.strict
            && folder
            && target == "out"
            && self.momo_build(
                "build",
                "scripts/build-cache.ts",
                &["electron.vite.config.ts"],
            )
        {
            return found(
                "momo-build",
                "scripts/build-cache.ts writes out/.build-stamp.json".into(),
            );
        }
        if folder {
            // The nearest package.json above the entry owns it (a monorepo package, else the root).
            let mut dir = parent_of(entry);
            loop {
                if self.tracked.contains(&join(dir, "package.json")) {
                    let relative = if dir.is_empty() {
                        target
                    } else {
                        &target[dir.len() + 1..]
                    };
                    if !packages.contains_key(dir) {
                        let outputs = if self.strict {
                            self.commanded_outputs(dir)
                        } else {
                            self.declared_outputs(dir)?
                        };
                        packages.insert(dir.to_owned(), outputs);
                    }
                    let why = packages[dir]
                        .iter()
                        .find(|(out, _)| out == relative)
                        .map(|(_, why)| why.clone());
                    if let Some(why) = why {
                        return found("build-tool-output", why);
                    }
                    let manifest = join(dir, "package.json");
                    if name.starts_with(".next")
                        && self.source.next_manifest(target)
                        && self.depends_on(&manifest, "next")
                    {
                        return found(
                            "next-output",
                            format!("next in {manifest}, its build manifest in {target}"),
                        );
                    }
                    break;
                }
                if dir.is_empty() {
                    break;
                }
                dir = parent_of(dir);
            }
        }
        if self.strict {
            return Ok(None);
        }
        let Some((source, line)) = self
            .ignored_by
            .get(entry)
            .or_else(|| self.ignored_by.get(target))
        else {
            return Ok(None);
        };
        if basename(source) != ".gitignore" || !self.tracked.contains(source) {
            return Ok(None);
        }
        let text = self.source.read_text(source).unwrap_or_default();
        match section_comment(&text, *line) {
            Some(comment) if names_build_output(comment) => found(
                "gitignore-build-section",
                format!("{source}:{line} under \"{comment}\""),
            ),
            _ => Ok(None),
        }
    }
}

/// The comment heading the `.gitignore` block that holds `line` (1-based), or none.
fn section_comment(text: &str, line: u64) -> Option<&str> {
    let lines: Vec<&str> = text
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect();
    let start = usize::try_from(line.checked_sub(2)?).ok()?;
    for index in (0..=start).rev() {
        let current = js_trim(lines.get(index).copied().unwrap_or(""));
        if current.is_empty() {
            return None;
        }
        if current.starts_with('#') {
            return Some(current);
        }
    }
    None
}

/// One of `BUILD_SECTION`'s words stands whole in the comment, any ASCII case.
fn names_build_output(comment: &str) -> bool {
    comment.split(|c: char| !is_word(c)).any(|word| {
        BUILD_SECTION
            .iter()
            .any(|known| known.eq_ignore_ascii_case(word))
    })
}

/// One `git check-ignore -v` record, `<source>:<line>:<pattern>\t<path>` (`/^(.*?):(\d+):[^\t]*\t(.*)$/`): the source
/// is before the first `:<digits>:` the rest of the record fits after, and neither part holds a line break.
pub fn check_ignore_record(record: &str) -> Option<(&str, u64, &str)> {
    let breaks = |text: &str| text.contains(['\n', '\r', '\u{2028}', '\u{2029}']);
    for (colon, _) in record.match_indices(':') {
        let source = &record[..colon];
        if breaks(source) {
            return None;
        }
        let rest = &record[colon + 1..];
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 || rest.as_bytes().get(digits) != Some(&b':') {
            continue;
        }
        let Some(tab) = rest[digits + 1..].find('\t') else {
            continue;
        };
        let path = &rest[digits + 1 + tab + 1..];
        if breaks(path) {
            continue;
        }
        if source.is_empty() || path.is_empty() {
            return None;
        }
        let line = rest[..digits].parse::<u64>().unwrap_or(u64::MAX);
        return Some((source, line, path));
    }
    None
}

/// The evidence on disk: files read from the worktree at `root` (lossy UTF-8, as node read them).
pub struct Disk {
    pub root: String,
}

impl Source for Disk {
    #[cfg(unix)]
    fn build_input(&self, relative: &str) -> Option<String> {
        super::aside::at::build_input(std::path::Path::new(&self.root), relative)
    }

    fn read_text(&self, relative: &str) -> io::Result<String> {
        let path = under(&self.root, relative);
        match std::fs::read(&path) {
            Ok(bytes) => Ok(String::from_utf8_lossy(&bytes).into_owned()),
            // A link to nothing.
            Err(error) if error.kind() == io::ErrorKind::NotFound && path.is_symlink() => {
                Err(io::Error::other(error))
            }
            Err(error) => Err(error),
        }
    }

    fn cache_dir_tagged(&self, relative: &str) -> bool {
        let Ok(mut file) = File::open(under(&self.root, relative).join("CACHEDIR.TAG")) else {
            return false;
        };
        let mut head = [0u8; CACHEDIR_SIGNATURE.len()];
        disk::read_into(&mut file, &mut head).is_ok_and(|_| head == CACHEDIR_SIGNATURE)
    }

    fn only_bytecode(&self, relative: &str) -> bool {
        let mut seen = 0;
        only_bytecode(&under(&self.root, relative), &mut seen)
    }

    fn next_manifest(&self, relative: &str) -> bool {
        let folder = under(&self.root, relative);
        only_next_writes(&folder)
            && NEXT_MANIFESTS.iter().any(|place| {
                let dir = folder.join(place);
                only_next_writes(&dir) && is_next_manifest(&dir.join("build-manifest.json"))
            })
    }
}

/// Every version checked writes these lists into its build manifest, whatever the build holds.
fn is_next_manifest(path: &Path) -> bool {
    let manifest = std::fs::symlink_metadata(path)
        .ok()
        .filter(std::fs::Metadata::is_file)
        .and_then(|_| std::fs::read(path).ok())
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok());
    manifest.is_some_and(|manifest| {
        manifest["pages"].is_object()
            && ["polyfillFiles", "lowPriorityFiles", "rootMainFiles"]
                .iter()
                .all(|list| manifest[list].is_array())
    })
}

/// Nothing at the top of `dir` but what Next puts there: a file somebody added keeps the folder.
fn only_next_writes(dir: &Path) -> bool {
    disk::entries(dir).is_ok_and(|entries| {
        entries.iter().all(|entry| {
            NEXT_WRITES.contains(&entry.name.as_str())
                || ["-manifest.json", "-manifest.js", ".nft.json"]
                    .iter()
                    .any(|end| entry.name.ends_with(end))
        })
    })
}

/// Every file under `dir` ends with `.pyc`, within `BYTECODE_SCAN_LIMIT` entries. A folder whose name is not UTF-8
/// fails it, as node's lossy name could not open it.
fn only_bytecode(dir: &Path, seen: &mut usize) -> bool {
    let Ok(entries) = disk::entries(dir) else {
        return false;
    };
    for entry in entries {
        *seen += 1;
        if *seen > BYTECODE_SCAN_LIMIT {
            return false;
        }
        if entry.kind == Kind::Dir {
            if entry.raw.to_str().is_none() || !only_bytecode(&dir.join(&entry.raw), seen) {
                return false;
            }
        } else if !entry.name.ends_with(".pyc") {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Row {
        name: String,
        entries: Vec<String>,
        tracked: Vec<String>,
        ignored_by: Vec<(String, IgnoredBy)>,
        texts: HashMap<String, String>,
        tagged: Vec<String>,
        bytecode: Vec<String>,
        verdicts: Option<Vec<Option<Regenerable>>>,
        error: Option<String>,
    }

    #[derive(Deserialize)]
    struct IgnoredBy {
        source: String,
        line: u64,
    }

    struct Table<'a>(&'a Row);

    impl Source for Table<'_> {
        fn read_text(&self, relative: &str) -> io::Result<String> {
            let text = self.0.texts.get(relative).cloned();
            text.ok_or_else(|| io::ErrorKind::NotFound.into())
        }
        fn cache_dir_tagged(&self, relative: &str) -> bool {
            self.0.tagged.iter().any(|tagged| tagged == relative)
        }
        fn only_bytecode(&self, relative: &str) -> bool {
            self.0.bytecode.iter().any(|dir| dir == relative)
        }
    }

    #[test]
    fn cache_only_proves_a_nested_node_cache_from_its_own_project() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        std::fs::create_dir_all(root.join("web/node_modules/.cache")).unwrap();
        let mut evidence = Evidence {
            tracked: HashSet::from(["web/package.json".into(), "bun.lock".into()]),
            ignored_by: HashMap::new(),
            source: Disk {
                root: root.to_str().unwrap().into(),
            },
            strict: true,
        };
        let entries = [
            "web/node_modules/.cache/".into(),
            "web/node_modules/next/".into(),
            "other/node_modules/.cache/".into(),
        ];
        let verdicts = evidence.classify(&entries).unwrap();
        assert_eq!(verdicts[0].as_ref().unwrap().reason, "node-cache");
        assert_eq!(&verdicts[1..], &[None, None]);
        evidence.tracked.remove("bun.lock");
        assert_eq!(evidence.classify(&entries).unwrap()[0], None);
    }

    #[test]
    fn classifies_as_the_typescript_did() {
        let rows: Vec<Row> =
            serde_json::from_str(include_str!("regenerable-captured.json")).unwrap();
        assert_eq!(rows.len(), 273);
        for row in &rows {
            let evidence = Evidence {
                tracked: row.tracked.iter().cloned().collect(),
                ignored_by: row
                    .ignored_by
                    .iter()
                    .map(|(path, by)| (path.clone(), (by.source.clone(), by.line)))
                    .collect(),
                source: Table(row),
                strict: false,
            };
            match (&row.verdicts, &row.error) {
                (Some(verdicts), _) => assert_eq!(
                    &evidence.classify(&row.entries).unwrap(),
                    verdicts,
                    "{}",
                    row.name
                ),
                (None, Some(error)) => assert_eq!(
                    &evidence.classify(&row.entries).unwrap_err().message,
                    error,
                    "{}",
                    row.name
                ),
                (None, None) => panic!("{} has neither", row.name),
            }
        }
    }

    /// Nobody asked for the deletion that follows, so a folder counts only as what one command by itself writes.
    #[test]
    fn a_pass_nobody_asked_for_takes_a_script_at_its_word_only() {
        let proven = |scripts: serde_json::Value, config: Option<(&str, &str)>, entry: &str| {
            let deps = ["vite", "typescript", "next", "electron-builder"].map(|dep| (dep, "1"));
            let deps: HashMap<_, _> = deps.into_iter().collect();
            let manifest = serde_json::json!({"scripts":scripts,"dependencies":deps}).to_string();
            let mut texts = HashMap::from([("package.json".to_owned(), manifest)]);
            texts.insert(".gitignore".into(), "# build output\n/*/\n".into());
            if let Some((name, text)) = config {
                texts.insert(name.to_owned(), text.to_owned());
            }
            let row = Row {
                name: String::new(),
                entries: Vec::new(),
                tracked: Vec::new(),
                ignored_by: Vec::new(),
                tagged: Vec::new(),
                bytecode: Vec::new(),
                verdicts: None,
                error: None,
                texts,
            };
            let evidence = Evidence {
                tracked: row.texts.keys().cloned().collect(),
                ignored_by: HashMap::from([(entry.to_owned(), (".gitignore".to_owned(), 2))]),
                source: Table(&row),
                strict: true,
            };
            evidence.classify(&[entry.to_owned()]).unwrap()[0].is_some()
        };
        let script = |command: &str, entry: &str| {
            proven(serde_json::json!({ "build": command }), None, entry)
        };
        assert!(script("vite build", "dist/"));
        assert!(script(
            "tsc --noEmit && vite build --mode production",
            "dist/"
        ));
        assert!(script("NODE_ENV=production 'vite' build;", "dist/"));
        assert!(script("vite build --outDir web", "web/"));
        assert!(script("tsc --outDir=lib", "lib/"));

        // Another program's option, or one of a command beside the build.
        assert!(!script("node export-notes.js --outDir notes", "notes/"));
        assert!(!script("vite build && ./save --out-dir notes", "notes/"));
        // The tool's name among another program's arguments.
        for command in [
            "echo vite build --outDir notes",
            "echo 'then vite build --outDir notes'",
            "./save vite build --outDir notes",
            "vite preview build --outDir notes",
            "tsc-watch --outDir notes",
        ] {
            assert!(!script(command, "notes/"), "{command}");
        }
        assert!(!script("echo vite build", "dist/"));
        // A folder named in quotes is that folder, whole.
        for quoted in ["\"notes backup\"", "'notes backup'", "notes' 'backup"] {
            let command = format!("vite build --outDir {quoted}");
            assert!(!script(&command, "notes/"), "{command}");
            assert!(script(&command, "notes backup/"), "{command}");
        }
        // What a shell makes of these is not known.
        for command in [
            "vite build --outDir \"notes",
            "vite build --outDir notes\\ backup",
            "vite build --outDir $OUT/notes",
            "vite build --outDir \"$OUT\"",
            "(vite build --outDir notes)",
            "vite build --outDir notes > log",
            "vite build --outDir notes --outDir web",
            "vite build --outDir",
            "vite build --outDir --watch notes",
            "vite build -- --outDir notes",
            "tsc --outDir notes --noEmit",
            // They build nothing.
            "tsc --outDir notes --showConfig",
            "tsc --listFilesOnly --outDir notes",
            "tsc --outDir notes --help",
            "tsc -h --outDir notes",
            "tsc --outDir notes --version",
            "tsc -v --outDir notes",
            "tsc --init --outDir notes",
            "tsc --all --outDir notes",
            "vite build --outDir notes --help",
            "vite build -h --outDir notes",
            "vite build -v --outDir notes",
        ] {
            assert!(!script(command, "notes/"), "{command}");
        }
        // The command writes elsewhere, so whoever made `dist/` it was not this build.
        for command in [
            "vite build --outDir web",
            "cd site && vite build",
            "vite build site",
            "vite build --emptyOutDir site",
            "vite build --config site/vite.config.ts",
            "vite build --root=site",
            "electron-builder -c.directories.output=release",
            // Its config is in no file that is read.
            "electron-builder",
        ] {
            assert!(!script(command, "dist/"), "{command}");
        }
        // Next's own folder counts by what is in it, as any other of its names.
        assert!(!script("next build", ".next/"));
        assert!(!script("next build --outDir notes", "notes/"));

        let config = |command: &str, name: &str, text: &str, entry: &str| {
            proven(
                serde_json::json!({ "build": command }),
                Some((name, text)),
                entry,
            )
        };
        let vite = |text: &str| config("vite build", "vite.config.ts", text, "dist/");
        assert!(vite("export default {}"));
        for text in [
            "export default { root: 'site' }",
            "config.root = 'site'",
            "export default { build: { outDir: out } }",
            "export default { build: { ['outDir']: 'web' } }",
            "import shared from './shared'\nexport default shared",
            "export default { ...shared }",
        ] {
            assert!(!vite(text), "{text}");
            // The option is relative to the root the config sets.
            let flag = "vite build --outDir dist";
            assert!(!config(flag, "vite.config.ts", text, "dist/"), "{text}");
        }
        let written = |text: &str| config("vite build", "vite.config.mjs", text, "notes/");
        assert!(written("export default { build: { outDir: 'notes' } }"));
        for text in [
            "export default {\n // outDir: 'notes'\n}",
            "/* outDir: 'notes' */ export default {}",
            "export default { build: { outDir: 'notes' + suffix } }",
            "export default { build: { outDir: 'notes', outDir: 'web' } }",
        ] {
            assert!(!written(text), "{text}");
        }
        let packaged = |text: &str, entry: &str| {
            config(
                "electron-builder --mac",
                "electron-builder.yml",
                text,
                entry,
            )
        };
        assert!(packaged("appId: a", "dist/"));
        assert!(!packaged(
            "directories:\n  output: release # 1\n",
            "release/"
        ));
        assert!(packaged(
            "directories:\n  output: my release\n",
            "my release/"
        ));
        assert!(!packaged("directories:\n  output: my release\n", "my/"));
        assert!(!packaged(
            "directories:\n  output: release/${version}\n",
            "release/"
        ));
        assert!(!packaged("extends: base.yml", "dist/"));
        let typed = |text: &str| config("tsc", "tsconfig.json", text, "lib/");
        assert!(typed(r#"{"compilerOptions":{"outDir":"./lib"}}"#));
        assert!(!typed(
            r#"{"compilerOptions":{"outDir":"./lib","noEmit":true}}"#
        ));
        // A heading in `.gitignore` is the person's word for a folder, not a tool's.
        assert!(!script("vite build", "notes/"));
    }

    /// A config that is there and cannot be read is no missing one, which would leave the tool's default.
    #[cfg(unix)]
    #[test]
    fn a_config_nobody_can_read_leaves_the_output_unknown() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let root = tempfile::tempdir().unwrap();
        let manifest = r#"{"scripts":{"build":"vite build"},"dependencies":{"vite":"1"}}"#;
        std::fs::write(root.path().join("package.json"), manifest).unwrap();
        let config = root.path().join("vite.config.ts");
        let proven = || {
            let tracked = ["package.json", "vite.config.ts", ".gitignore"];
            let evidence = Evidence {
                tracked: tracked.map(str::to_owned).into(),
                ignored_by: HashMap::from([("dist/".to_owned(), (".gitignore".to_owned(), 1))]),
                source: Disk {
                    root: root.path().to_str().unwrap().to_owned(),
                },
                strict: true,
            };
            evidence.classify(&["dist/".to_owned()]).unwrap()[0].is_some()
        };
        assert!(proven());
        std::fs::write(&config, "export default {}").unwrap();
        assert!(proven());
        let mode = |mode| std::fs::set_permissions(&config, PermissionsExt::from_mode(mode));
        mode(0o000).unwrap();
        // Root reads everything.
        assert!(!proven() || std::fs::read(&config).is_ok());
        std::fs::remove_file(&config).unwrap();
        symlink("gone.ts", &config).unwrap();
        assert!(!proven());
        std::fs::remove_file(&config).unwrap();
        std::fs::create_dir(&config).unwrap();
        assert!(!proven());
    }

    /// `.next-notes` beside `.next`: the name proves nothing, and neither does a manifest next to somebody's files.
    #[test]
    fn a_next_folder_holds_nexts_own_manifest_and_nothing_else_at_its_top() {
        let root = tempfile::tempdir().unwrap();
        let disk = Disk {
            root: root.path().to_str().unwrap().to_owned(),
        };
        let put = |path: &str, text: &str| {
            let path = root.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        let manifest = r#"{"pages":{"/_app":[]},"devFiles":[],"polyfillFiles":[],"lowPriorityFiles":[],"rootMainFiles":[]}"#;
        put(".next-e2e/build-manifest.json", manifest);
        put(".next-e2e/routes-manifest.json", "{}");
        put(".next-e2e/server/app/page.js", "");
        put(".next-dev/dev/build-manifest.json", manifest);
        put(".next-dev/types/routes.d.ts", "");
        assert!(disk.next_manifest(".next-e2e"));
        assert!(disk.next_manifest(".next-dev"));

        put(".next-notes/build-manifest.json", "{}");
        assert!(!disk.next_manifest(".next-notes"));
        put(".next-notes/build-manifest.json", manifest);
        put(".next-notes/todo.md", "mine");
        assert!(!disk.next_manifest(".next-notes"));
        put(".next-dev/dev/plan.md", "mine");
        assert!(!disk.next_manifest(".next-dev"));
        assert!(!disk.next_manifest(".next-gone"));
    }

    #[test]
    fn reads_check_ignore_as_the_typescript_did() {
        assert_eq!(
            check_ignore_record(".gitignore:1:.env\t.env"),
            Some((".gitignore", 1, ".env"))
        );
        assert_eq!(
            check_ignore_record("a:b:3:x\ty"),
            Some(("a:b", 3, "y")),
            "the source runs to the first `:<digits>:` that fits"
        );
        assert_eq!(check_ignore_record("s:2:p\tq\tr"), Some(("s", 2, "q\tr")));
        assert_eq!(
            check_ignore_record(":2:p\tq"),
            None,
            "an empty source is no record"
        );
        assert_eq!(check_ignore_record("s:2:p\t"), None);
        assert_eq!(check_ignore_record("s:2:p\tq\r"), None);
        assert_eq!(check_ignore_record("s:x:p\tq"), None);
        assert_eq!(check_ignore_record("s\r:2:p\tq"), None);
        assert_eq!(check_ignore_record("s:2:p q"), None);
    }

    #[test]
    fn spells_paths_as_node_s_posix_path_does() {
        for (path, dir, base, normalized) in [
            ("a/b", "a", "b", "a/b"),
            ("a/b/", "a", "b", "a/b/"),
            ("a", ".", "a", "a"),
            ("/a", "/", "a", "/a"),
            ("//a", "//", "a", "/a"),
            ("a//b", "a/", "b", "a/b"),
            ("", ".", "", "."),
            ("./x/../../y", "./x/../..", "y", "../y"),
            ("/..", "/", "..", "/"),
            ("./", ".", ".", "./"),
        ] {
            assert_eq!(dirname(path), dir, "dirname {path}");
            assert_eq!(basename(path), base, "basename {path}");
            assert_eq!(normalize(path), normalized, "normalize {path}");
        }
    }
}
