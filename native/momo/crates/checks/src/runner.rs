//! What runs a check: the test runner a command invokes, the reporter that records each result as it ends, and the
//! narrowed command that runs only what has no reusable pass.
//!
//! Known runners: Playwright (`playwright test`), Vitest, Jest and `cargo test`, called directly (`npx`, `bunx`,
//! `pnpm exec`, a path to the binary) or through a package script that is that one command (`bun run e2e` where
//! `"e2e": "playwright test"`). Playwright's reporter also rides in the environment (`PW_TEST_REPORTER`), so a
//! Playwright run inside any script is recorded. Anything else is a plain command: one result, its exit code.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::Value;

pub const PLAYWRIGHT_REPORTER: &str = include_str!("reporters/playwright.cjs");
pub const VITEST_REPORTER: &str = include_str!("reporters/vitest.mjs");
pub const JEST_REPORTER: &str = include_str!("reporters/jest.cjs");
pub const RESULTS_ENV: &str = "MOMO_CHECK_RESULTS";

pub fn reporters_digest() -> String {
    crate::inputs::sha256_hex(
        [PLAYWRIGHT_REPORTER, VITEST_REPORTER, JEST_REPORTER]
            .concat()
            .as_bytes(),
    )
}

pub struct Reporters {
    pub playwright: PathBuf,
    pub vitest: PathBuf,
    pub jest: PathBuf,
}

/// Writes the reporters into the store, once per version of them.
pub fn install_reporters(store: &Path) -> io::Result<Reporters> {
    let dir = store.join("reporters").join(&reporters_digest()[..12]);
    crate::development::ensure_directory(&dir)?;
    let put = |name: &str, text: &str| -> io::Result<PathBuf> {
        let path = dir.join(name);
        if fs::read_to_string(&path).ok().as_deref() != Some(text) {
            let tmp = dir.join(format!("{name}.tmp{}", std::process::id()));
            fs::write(&tmp, text)?;
            fs::rename(&tmp, &path)?;
        }
        Ok(path)
    };
    Ok(Reporters {
        playwright: put("playwright-reporter.cjs", PLAYWRIGHT_REPORTER)?,
        vitest: put("vitest-reporter.mjs", VITEST_REPORTER)?,
        jest: put("jest-reporter.cjs", JEST_REPORTER)?,
    })
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Playwright,
    Vitest,
    Jest,
    Cargo,
    Command,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Playwright => "playwright",
            Kind::Vitest => "vitest",
            Kind::Jest => "jest",
            Kind::Cargo => "cargo test",
            Kind::Command => "command",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Detected {
    pub kind: Kind,
    /// npm passes arguments on to a script only after `--`.
    pub needs_dashdash: bool,
    /// The command runs through this package script.
    pub script: Option<String>,
}

fn base(token: &str) -> String {
    let name = token.rsplit(['/', '\\']).next().unwrap_or(token);
    let name = name.to_ascii_lowercase();
    for ext in [".cmd", ".exe", ".ps1", ".js", ".mjs", ".cjs"] {
        if let Some(stem) = name.strip_suffix(ext) {
            return stem.to_string();
        }
    }
    name
}

/// The runner a single command line invokes, if any.
fn runner_in(tokens: &[String]) -> Option<Kind> {
    let (launcher, args) = tokens.split_first()?;
    let launcher = base(launcher);
    let forwarded = match (launcher.as_str(), args) {
        ("npm" | "pnpm" | "yarn", [exec, rest @ ..]) if exec == "exec" => Some(rest),
        ("bun", [x, rest @ ..]) if x == "x" => Some(rest),
        ("npx" | "bunx" | "node", rest) => Some(rest),
        _ => None,
    };
    let (exe, args) = if let Some(rest) = forwarded {
        let at = rest
            .iter()
            .position(|a| !matches!(a.as_str(), "--" | "-y" | "--yes" | "--no-install"))?;
        (base(&rest[at]), &rest[at + 1..])
    } else {
        (launcher, args)
    };
    match exe.as_str() {
        "playwright" if args.first().is_some_and(|arg| arg == "test") => Some(Kind::Playwright),
        "vitest" => Some(Kind::Vitest),
        "jest" => Some(Kind::Jest),
        "cargo"
            if args
                .iter()
                .find(|a| !a.starts_with('+'))
                .is_some_and(|a| a == "test") =>
        {
            Some(Kind::Cargo)
        }
        _ => None,
    }
}

/// A package script that is one plain command (no `&&`, `;`, pipes, redirects or substitutions), split in words.
fn plain_script(text: &str) -> Option<Vec<String>> {
    const SHELL: &[&str] = &["&&", "||", ";", "|", ">", "<", "$(", "`", "&"];
    if SHELL.iter().any(|s| text.contains(s)) {
        return None;
    }
    Some(text.split_whitespace().map(str::to_string).collect())
}

pub(crate) fn script_text(cwd: &Path, name: &str) -> Option<String> {
    let text = fs::read_to_string(cwd.join("package.json")).ok()?;
    let json: Value = serde_json::from_str(&text).ok()?;
    json.get("scripts")?.get(name)?.as_str().map(str::to_string)
}

pub fn detect(argv: &[String], cwd: &Path) -> Detected {
    let plain = |kind| Detected {
        kind,
        needs_dashdash: false,
        script: None,
    };
    if let Some(kind) = runner_in(argv) {
        return plain(kind);
    }
    // `bun run X`, `npm run X`, `npm test`, `pnpm X`, `yarn X`.
    let pm = argv.first().map(|t| base(t)).unwrap_or_default();
    if !matches!(pm.as_str(), "bun" | "npm" | "pnpm" | "yarn") {
        return plain(Kind::Command);
    }
    let tail = &argv[1..];
    let (name, bin_args) = match tail {
        [run, name, ..] if run == "run" || run == "run-script" => (name.as_str(), &tail[1..]),
        [test, ..] if matches!(test.as_str(), "test" | "t") && pm != "bun" => ("test", tail),
        [name, ..] if pm == "pnpm" || pm == "yarn" => (name.as_str(), tail),
        _ => return plain(Kind::Command),
    };
    let Some(text) = script_text(cwd, name) else {
        // These package managers fall back to an installed binary when there is no script of that name.
        return plain(if pm == "npm" {
            Kind::Command
        } else {
            runner_in(bin_args).unwrap_or(Kind::Command)
        });
    };
    match plain_script(&text).and_then(|words| runner_in(&words)) {
        // cargo through a package script is left alone: its arguments would land after `--`.
        Some(kind) if kind != Kind::Cargo => Detected {
            kind,
            needs_dashdash: pm == "npm" && !argv.iter().any(|a| a == "--"),
            script: Some(name.to_string()),
        },
        _ => Detected {
            script: Some(name.to_owned()),
            ..plain(Kind::Command)
        },
    }
}

/// One result line a reporter wrote.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Record {
    /// What identifies the result across runs.
    pub key: String,
    pub status: String,
    pub ms: u64,
    /// A file's own record (Vitest, Jest): narrowing works by file.
    pub file_record: bool,
    pub runner: String,
    pub project: String,
    /// Relative to the runner's root (Playwright's `rootDir`, Vitest's `root`, Jest's `rootDir`).
    pub file: String,
    /// The file's absolute path, where the reporter knows it.
    #[serde(default)]
    pub abs: String,
    pub titles: Vec<String>,
    pub config: String,
    /// The first line of what failed, where the reporter knows it (a failed test's first error).
    #[serde(default)]
    pub error: String,
}

/// Results in the order written; the last line for a key wins where they are merged. Two Vitest or Jest tests with
/// the same full name in one file (allowed there) get `#2`, `#3` after the first, so a failure is never folded into a
/// pass of its namesake; Playwright refuses duplicate titles, and its repeated lines are one test's retries.
pub fn read_results(path: &Path) -> (Vec<Record>, Option<String>) {
    let mut out = Vec::new();
    let mut end = None;
    let mut seen: HashMap<String, usize> = HashMap::new();
    let Ok(text) = fs::read_to_string(path) else {
        return (out, end);
    };
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        if let Some(e) = v.get("end").and_then(Value::as_str) {
            end = Some(e.to_string());
            continue;
        }
        let runner = s("runner");
        let titles: Vec<String> = v
            .get("titles")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let kind = s("kind");
        let file_record = kind == "file";
        let (project, file, config) = (s("project"), s("file"), s("config"));
        let key = match (runner.as_str(), kind.as_str()) {
            // An error outside any test: never reusable (its status is always failed).
            (_, "error") => format!("{runner} error|{}", titles.join(" ")),
            ("playwright", _) => format!(
                "playwright|{config}|{}",
                test_list_line(&project, &file, &titles)
            ),
            ("vitest", "file") => format!("vitest file|{project}|{file}"),
            ("vitest", _) => format!("vitest|{project}|{file}|{}", titles.join(" > ")),
            ("jest", "file") => format!("jest file|{file}"),
            ("jest", _) => format!("jest|{file}|{}", titles.join(" > ")),
            ("cargo", _) => format!("cargo|{file}|{}", titles.join("")),
            _ => format!("{runner}|{file}|{}", titles.join(" > ")),
        };
        let key = if matches!(runner.as_str(), "vitest" | "jest") && !file_record {
            let n = seen.entry(key.clone()).or_default();
            *n += 1;
            if *n > 1 { format!("{key} #{n}") } else { key }
        } else {
            key
        };
        out.push(Record {
            key,
            status: s("status"),
            ms: v.get("ms").and_then(Value::as_f64).unwrap_or(0.0).max(0.0) as u64,
            file_record,
            runner,
            project,
            file,
            abs: s("abs"),
            titles,
            config,
            error: s("error"),
        });
    }
    (out, end)
}

/// A test as Playwright's `--test-list` names it.
pub fn test_list_line(project: &str, file: &str, titles: &[String]) -> String {
    let mut line = format!("[{project}] › {file}");
    for t in titles {
        line.push_str(" › ");
        line.push_str(t);
    }
    line
}

/// The binary a `Running …` line names, without the build hash: `unittests src/lib.rs (momo_checks)`.
fn cargo_binary(line: &str) -> String {
    match line.rsplit_once(" (") {
        Some((desc, path)) => {
            let stem = path
                .trim_end_matches(')')
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or("")
                .trim_end_matches(".exe");
            let krate = stem.rsplit_once('-').map_or(stem, |(name, _)| name);
            format!("{desc} ({krate})")
        }
        None => line.to_string(),
    }
}

fn cargo_count(line: &str) -> Option<usize> {
    let (n, unit) = line.strip_prefix("running ")?.split_once(' ')?;
    match unit {
        "test" | "tests" => n.parse().ok(),
        _ => None,
    }
}

/// A child can print between libtest's `test name ... ` and the outcome, even running its own
/// libtest. Only the parent reports the result of the announced test.
fn cargo_split_status<'a>(
    lines: &mut std::iter::Peekable<impl Iterator<Item = &'a str>>,
) -> Option<&'static str> {
    let mut nested = 0;
    let mut status = None;
    loop {
        // At EOF the last marker could be child output with the parent cut off.
        let &line = lines.peek()?;
        if line.starts_with("Running ") || line.starts_with("Doc-tests ") {
            break;
        }
        if cargo_count(line).is_some() {
            if status.is_some() {
                break;
            }
            nested += 1;
        } else if nested > 0 {
            if line.starts_with("test result:") {
                nested -= 1;
            }
        } else if line.starts_with("test ") || line == "failures:" {
            break;
        } else if matches!(line, "FAILED" | "ok") {
            let candidate = if line == "FAILED" { "failed" } else { "passed" };
            // Conflicting bare lines do not identify which one came from the parent.
            if status.is_some_and(|previous| previous != candidate) {
                return None;
            }
            status = Some(candidate);
        }
        lines.next();
    }
    status
}

/// `cargo test`'s per-test results and whether the one-line results alone account for every
/// announced test. Recovered results are useful for the summary but cannot justify a narrower rerun.
pub fn cargo_results(log: &str) -> (Vec<Record>, bool) {
    let mut binary = String::new();
    let mut out: Vec<Record> = Vec::new();
    let mut seen = HashMap::<String, usize>::new();
    let mut announced: Vec<(usize, usize)> = Vec::new();
    let mut in_tests = false;
    let mut ambiguous = false;
    let mut lines = log.lines().map(str::trim).peekable();
    while let Some(t) = lines.next() {
        if let Some(rest) = t.strip_prefix("Running ") {
            binary = cargo_binary(rest);
            in_tests = false;
            continue;
        }
        if let Some(rest) = t.strip_prefix("Doc-tests ") {
            binary = format!("doc-tests {rest}");
            in_tests = false;
            continue;
        }
        if let Some(n) = cargo_count(t) {
            announced.push((n, 0));
            in_tests = n > 0;
            continue;
        }
        if t.starts_with("test result:") || t == "failures:" {
            in_tests = false;
            continue;
        }
        let Some(rest) = t.strip_prefix("test ") else {
            continue;
        };
        let Some((name, outcome)) = rest
            .rsplit_once(" ... ")
            .or_else(|| rest.strip_suffix(" ...").map(|name| (name, "")))
        else {
            continue;
        };
        let status = match outcome
            .split_whitespace()
            .next()
            .map(|w| w.trim_end_matches(','))
        {
            Some("ok") => "passed",
            Some("FAILED") => "failed",
            Some("ignored") => "skipped",
            _ if in_tests && !name.is_empty() && !name.contains(char::is_whitespace) => {
                ambiguous = true;
                let Some(status) = cargo_split_status(&mut lines) else {
                    continue;
                };
                status
            }
            _ => continue,
        };
        let key = format!("cargo|{binary}|{name}");
        if let Some(&i) = seen.get(&key) {
            ambiguous = true;
            // A repeated pass must not mask a failure or fill an absent test's slot.
            if status == "failed" {
                out[i].status = status.into();
            }
            continue;
        }
        seen.insert(key.clone(), out.len());
        if let Some(last) = announced.last_mut() {
            last.1 += 1;
        }
        out.push(Record {
            key,
            status: status.into(),
            ms: 0,
            file_record: false,
            runner: "cargo".into(),
            project: String::new(),
            file: binary.clone(),
            abs: String::new(),
            titles: vec![name.to_string()],
            config: String::new(),
            error: String::new(),
        });
    }
    let complete =
        !ambiguous && !announced.is_empty() && announced.iter().all(|(n, seen)| n == seen);
    (out, complete)
}

/// Only a diagnostic for the failed parent, never a test record. Wrappers may drop the reporter's environment.
pub(crate) fn playwright_log_diagnostic(log: &Path, cwd: &Path) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};

    const LIMIT: u64 = 256 * 1024;
    let mut file = fs::File::open(log).ok()?;
    let len = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(len.saturating_sub(LIMIT))).ok()?;
    let mut bytes = Vec::with_capacity(len.min(LIMIT) as usize);
    file.take(LIMIT).read_to_end(&mut bytes).ok()?;
    // A CSI changes presentation (colour or cursor), not the error. No other escape is copied to the answer.
    let mut csi = 0;
    bytes.retain(|b| {
        csi = match (csi, *b) {
            (0, 0x1b) => 1,
            (1, b'[') => 2,
            (2, 0x20..=0x3f) => 2,
            (0, _) => return true,
            _ => 0,
        };
        false
    });
    let text = String::from_utf8_lossy(&bytes);
    let mut location = None;
    let mut in_first_failure = false;
    let mut reason = None;
    let mut failed = 0;
    let mut passed = None;
    let mut skipped = None;
    let mut unrun = None;
    for line in text.split(['\r', '\n']).map(str::trim) {
        if let Some((n, header)) = line.split_once(") ")
            && n.parse::<u32>().is_ok()
        {
            in_first_failure = location.is_none();
            if in_first_failure {
                location = playwright_location(header, cwd);
            }
        } else if in_first_failure && location.is_some() && reason.is_none() {
            reason = if line.starts_with("Error: expect(") || line.starts_with("AssertionError") {
                Some("assertion failed")
            } else if line.starts_with("TimeoutError:") || line.starts_with("Test timeout of ") {
                Some("timeout")
            } else {
                None
            };
        }
        if let Some((n, what)) = line.split_once(' ')
            && let Ok(n) = n.parse::<u32>()
        {
            match what {
                "failed" => failed = n,
                "did not run" => unrun = Some(n),
                "skipped" => skipped = Some(n),
                s if s == "passed" || s.starts_with("passed (") => passed = Some(n),
                _ => {}
            }
        } else if failed > 0 && location.is_none() {
            location = playwright_location(line, cwd);
        }
    }
    let location = location?;
    if failed == 0 && reason.is_none() {
        return None;
    }
    let mut error = format!(
        "Playwright output: {} at {location}",
        reason.unwrap_or("test failure")
    );
    for (n, label) in [
        ((failed > 0).then_some(failed), "failed"),
        (passed, "passed"),
        (unrun, "did not run"),
        (skipped, "skipped"),
    ] {
        if let Some(n) = n {
            use std::fmt::Write;
            let _ = write!(error, "; {n} {label}");
        }
    }
    Some(error)
}

fn playwright_location(header: &str, cwd: &Path) -> Option<String> {
    let header = if header.starts_with('[') {
        header.split_once("] › ")?.1
    } else {
        header
    };
    let (location, _) = header.split_once(" › ")?;
    let (file_line, column) = location.rsplit_once(':')?;
    let (file, line) = file_line.rsplit_once(':')?;
    let (line, column) = (line.parse::<u32>().ok()?, column.parse::<u32>().ok()?);
    if line == 0 || column == 0 || file.len() > 240 {
        return None;
    }
    let path = Path::new(file);
    // Never return a title, an absolute path or an arbitrary stdout token disguised as a source location.
    if path
        .components()
        .all(|part| matches!(part, std::path::Component::Normal(_)))
        && file
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-/\\ ".contains(&b))
        && cwd.join(path).is_file()
    {
        Some(format!("{file}:{line}:{column}"))
    } else {
        Some(format!("line {line}:{column}"))
    }
}

/// What a run of the command becomes: the runner's reporter, and when narrowing, what is left out.
#[derive(Default, Debug, PartialEq)]
pub struct Rewrite {
    /// The whole command to run.
    pub argv: Vec<String>,
    pub env: BTreeMap<String, String>,
    /// Files written for the run (a test list).
    pub files: Vec<(PathBuf, String)>,
    /// Why some earlier passes are run again anyway.
    pub notes: Vec<String>,
    /// Earlier passes this run leaves out, by key.
    pub skipped: BTreeSet<String>,
    /// Every test has a reusable pass: nothing to run.
    pub nothing_left: bool,
}

/// What narrowing reads.
pub struct Earlier<'a> {
    /// The earlier results that may be reused: every result of the run reused from (the last per key), less those of
    /// test files changed since.
    pub records: &'a [Record],
    /// That run went through to its end, so its list of tests is whole.
    pub complete: bool,
    /// Nothing changed since that run: only what did not pass runs again, by test name where the runner allows.
    pub failed_only: bool,
    /// Where Playwright's test list goes.
    pub list_path: &'a Path,
    /// Every Jest test file (`--listTests`), when asked.
    pub jest_files: Option<&'a [String]>,
}

/// Escapes a path for a glob (picomatch, tinyglobby).
fn glob_escape(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for c in path.chars() {
        if "\\*?[]{}()!+@|#".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Escapes text for a JavaScript regular expression.
fn regex_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if "\\^$.*+?()[]{}|/".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// The command for `detected`; with `narrow`, what has a reusable pass is left out.
pub fn rewrite(
    detected: &Detected,
    argv: &[String],
    reporters: &Reporters,
    narrow: Option<&Earlier>,
) -> Rewrite {
    let mut rw = Rewrite::default();
    rw.env.insert(
        "PW_TEST_REPORTER".into(),
        reporters.playwright.display().to_string(),
    );
    let mut extra: Vec<String> = Vec::new();
    let mut command = argv.to_vec();
    match detected.kind {
        Kind::Vitest => {
            if !argv.iter().any(|a| a.starts_with("--reporter")) {
                extra.push("--reporter=default".into());
            }
            extra.push(format!("--reporter={}", reporters.vitest.display()));
        }
        Kind::Jest => {
            if !argv.iter().any(|a| a.starts_with("--reporters")) {
                extra.push("--reporters=default".into());
            }
            extra.push(format!("--reporters={}", reporters.jest.display()));
        }
        // Every test binary runs even after one failed, so a failed run still says what passed.
        Kind::Cargo if !argv.iter().any(|a| a == "--no-fail-fast") => {
            let dashdash = argv.iter().position(|a| a == "--").unwrap_or(argv.len());
            if let Some(at) = argv[..dashdash].iter().position(|a| a == "test") {
                command.insert(at + 1, "--no-fail-fast".into());
            }
        }
        _ => {}
    }
    if let Some(e) = narrow {
        match detected.kind {
            Kind::Playwright => narrow_playwright(e, &mut extra, &mut rw),
            Kind::Vitest => narrow_vitest(e, &mut extra, &mut rw),
            Kind::Jest => narrow_jest(e, &mut extra, &mut rw),
            Kind::Cargo => narrow_cargo(e, argv, &mut extra, &mut rw),
            Kind::Command => {}
        }
    }
    if !extra.is_empty() && detected.needs_dashdash {
        command.push("--".into());
    }
    command.extend(extra);
    rw.argv = command;
    rw
}

fn narrow_playwright(e: &Earlier, extra: &mut Vec<String>, rw: &mut Rewrite) {
    let tests: Vec<&Record> = e
        .records
        .iter()
        .filter(|r| r.runner == "playwright" && !r.key.contains(" error|"))
        .collect();
    let configs: BTreeSet<&str> = tests.iter().map(|r| r.config.as_str()).collect();
    if configs.len() > 1 {
        rw.notes.push(format!(
            "the earlier run recorded {} Playwright configs; everything runs again",
            configs.len()
        ));
        return;
    }
    // A list of what to leave out rather than Playwright's --last-failed: its `.last-run.json` is the last run of any
    // command in that output folder, and it does not name the tests a run that was cut off never reached.
    let mut lines = Vec::new();
    for t in tests.iter().filter(|r| r.status == "passed") {
        // --test-list splits at `›` and matches a title path as a prefix: a title holding `›`, or a test whose
        // titles begin another test's, cannot be named alone.
        let unnameable = t.titles.iter().any(|x| x.contains('›') || x.contains('>'))
            || t.project.contains(['[', ']'])
            || tests.iter().any(|u| {
                u.project == t.project
                    && u.file == t.file
                    && u.titles.len() > t.titles.len()
                    && u.titles[..t.titles.len()] == t.titles[..]
            });
        if unnameable {
            continue;
        }
        lines.push(test_list_line(&t.project, &t.file, &t.titles));
        rw.skipped.insert(t.key.clone());
    }
    if lines.is_empty() {
        return;
    }
    rw.files
        .push((e.list_path.to_path_buf(), lines.join("\n") + "\n"));
    extra.push("--test-list-invert".into());
    extra.push(e.list_path.display().to_string());
    extra.push("--pass-with-no-tests".into());
}

fn narrow_vitest(e: &Earlier, extra: &mut Vec<String>, rw: &mut Rewrite) {
    let records: Vec<&Record> = e.records.iter().filter(|r| r.runner == "vitest").collect();
    let files: Vec<&&Record> = records.iter().filter(|r| r.file_record).collect();
    let projects: BTreeSet<&str> = files.iter().map(|r| r.project.as_str()).collect();
    // Rerun by test name: the files that failed, and in them only the tests that did not pass (`-t`, matched against
    // the test's full name, its suites and its own name joined by spaces). Only where every failed file has a failed
    // test to name (a file that did not load, or a failed hook, names none) and no name holds `>`, which the
    // reporter's split cannot give back.
    if e.failed_only && e.complete {
        let failed_files: BTreeSet<(&str, &str)> = files
            .iter()
            .filter(|f| f.status != "passed")
            .map(|f| (f.project.as_str(), f.file.as_str()))
            .collect();
        let failed_tests: Vec<&&Record> = records
            .iter()
            .filter(|r| !r.file_record && !matches!(r.status.as_str(), "passed" | "skipped"))
            .collect();
        let nameable = !failed_files.is_empty()
            && failed_files
                .iter()
                .all(|(p, f)| failed_tests.iter().any(|t| t.project == *p && t.file == *f))
            && failed_tests
                .iter()
                .all(|t| !t.titles.iter().any(|x| x.contains('>')))
            && !records.iter().any(|r| r.key.starts_with("vitest error|"));
        if nameable {
            let names: BTreeSet<String> = failed_tests
                .iter()
                .map(|t| regex_escape(&t.titles.join(" ")))
                .collect();
            let paths: BTreeSet<&str> = failed_files.iter().map(|(_, f)| *f).collect();
            extra.extend(paths.iter().map(|p| (*p).to_string()));
            extra.push("-t".into());
            extra.push(format!(
                "(?:^| )(?:{})$",
                names.into_iter().collect::<Vec<_>>().join("|")
            ));
            for r in &records {
                if r.status == "passed" && !r.file_record {
                    rw.skipped.insert(r.key.clone());
                }
                if r.file_record && r.status == "passed" {
                    rw.skipped.insert(r.key.clone());
                }
            }
            return;
        }
    }
    if !e.complete && projects.len() > 1 {
        rw.notes.push(
            "the earlier run stopped part way through several Vitest projects; a file left out by --exclude would be \
             left out of every project, so everything runs again"
                .into(),
        );
        return;
    }
    // A file is left out only when it passed in every project it ran in.
    let mut by_file: HashMap<&str, bool> = HashMap::new();
    for f in &files {
        let entry = by_file.entry(f.file.as_str()).or_insert(true);
        *entry &= f.status == "passed";
    }
    let mut passed: Vec<&str> = by_file
        .into_iter()
        .filter(|(_, ok)| *ok)
        .map(|(f, _)| f)
        .collect();
    passed.sort_unstable();
    if passed.is_empty() {
        return;
    }
    for f in &passed {
        extra.push(format!("--exclude={}", glob_escape(f)));
    }
    for r in &records {
        if passed.contains(&r.file.as_str()) {
            rw.skipped.insert(r.key.clone());
        }
    }
    extra.push("--passWithNoTests".into());
}

fn narrow_jest(e: &Earlier, extra: &mut Vec<String>, rw: &mut Rewrite) {
    // Jest has no exclusion that keeps the configuration's own (`--testPathIgnorePatterns` replaces it), so the files
    // to run are named instead: every test file (`--listTests`, which `check` asks for first) but those that passed.
    // Not `--onlyFailures`: it reads Jest's own cache of the last run of any command, not the run reused from.
    let Some(all) = e.jest_files else {
        return;
    };
    let passed: BTreeSet<&str> = e
        .records
        .iter()
        .filter(|r| r.runner == "jest" && r.file_record && r.status == "passed")
        .map(|r| r.abs.as_str())
        .collect();
    if passed.is_empty() {
        return;
    }
    let remaining: Vec<&String> = all
        .iter()
        .filter(|f| !passed.contains(f.as_str()))
        .collect();
    for r in e.records.iter().filter(|r| r.runner == "jest") {
        if passed.contains(r.abs.as_str()) {
            rw.skipped.insert(r.key.clone());
        }
    }
    if remaining.is_empty() {
        rw.nothing_left = true;
        return;
    }
    extra.push("--passWithNoTests".into());
    extra.push("--runTestsByPath".into());
    extra.extend(remaining.into_iter().cloned());
}

fn narrow_cargo(e: &Earlier, argv: &[String], extra: &mut Vec<String>, rw: &mut Rewrite) {
    // By exact test name, after `--`: only when nothing changed, the earlier run reported every test of every
    // binary, and the command passes nothing to the test binaries itself.
    if !e.failed_only || !e.complete || argv.iter().any(|a| a == "--") {
        return;
    }
    let tests: Vec<&Record> = e.records.iter().filter(|r| r.runner == "cargo").collect();
    let name = |r: &Record| r.titles.first().cloned().unwrap_or_default();
    let failed: BTreeSet<String> = tests
        .iter()
        .filter(|r| !matches!(r.status.as_str(), "passed" | "skipped"))
        .map(|r| name(r))
        .collect();
    if failed.is_empty() {
        return;
    }
    for r in &tests {
        // A pass reused only where no test of the same name failed in another binary: the filter runs it everywhere.
        if r.status == "passed" && !failed.contains(&name(r)) {
            rw.skipped.insert(r.key.clone());
        }
    }
    extra.push("--".into());
    extra.push("--exact".into());
    extra.extend(failed);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(s: &str) -> Vec<String> {
        s.split_whitespace().map(str::to_string).collect()
    }

    #[test]
    fn finds_the_runner_a_command_invokes() {
        let cwd = std::env::temp_dir();
        assert_eq!(
            detect(&argv("npx playwright test --project=chromium"), &cwd).kind,
            Kind::Playwright
        );
        assert_eq!(
            detect(&argv("bunx playwright test"), &cwd).kind,
            Kind::Playwright
        );
        assert_eq!(
            detect(&argv("node_modules/.bin/vitest run"), &cwd).kind,
            Kind::Vitest
        );
        assert_eq!(detect(&argv("pnpm exec jest"), &cwd).kind, Kind::Jest);
        assert_eq!(
            detect(&argv("npm exec -- vitest run"), &cwd).kind,
            Kind::Vitest
        );
        assert_eq!(detect(&argv("pnpm vitest run"), &cwd).kind, Kind::Vitest);
        assert_eq!(
            detect(&argv("cargo test --workspace"), &cwd).kind,
            Kind::Cargo
        );
        assert_eq!(detect(&argv("cargo build"), &cwd).kind, Kind::Command);
        assert_eq!(
            detect(&argv("playwright install"), &cwd).kind,
            Kind::Command
        );
        assert_eq!(
            detect(&argv("./scripts/release-check.sh"), &cwd).kind,
            Kind::Command
        );
        for command in [
            "bun scripts/check-types.ts -- tsc --noEmit",
            "node wrapper.cjs -- playwright test",
            "echo jest",
        ] {
            let args = argv(command);
            let detected = detect(&args, &cwd);
            assert_eq!(detected.kind, Kind::Command, "{command}");
            assert_eq!(rewrite(&detected, &args, &reporters(), None).argv, args);
        }
    }

    #[test]
    fn reads_a_package_script_that_is_one_runner_command() {
        let dir = std::env::temp_dir().join(format!("momo-detect-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("package.json"),
            r#"{"scripts":{"e2e":"playwright test","test":"vitest run","gate":"tsc && vitest run"}}"#,
        )
        .unwrap();
        let e2e = detect(&argv("bun run e2e"), &dir);
        assert_eq!(e2e.kind, Kind::Playwright);
        assert!(!e2e.needs_dashdash);
        let npm = detect(&argv("npm test"), &dir);
        assert_eq!(npm.kind, Kind::Vitest);
        assert!(npm.needs_dashdash);
        assert_eq!(detect(&argv("npm run gate"), &dir).kind, Kind::Command);
        let _ = fs::remove_dir_all(dir);
    }

    fn rec(
        runner: &str,
        project: &str,
        file: &str,
        titles: &[&str],
        status: &str,
        file_record: bool,
    ) -> Record {
        Record {
            key: format!(
                "{runner}|{project}|{file}|{}|{file_record}",
                titles.join(">")
            ),
            status: status.into(),
            ms: 10,
            file_record,
            runner: runner.into(),
            project: project.into(),
            file: file.into(),
            abs: format!("/r/{file}"),
            titles: titles.iter().map(|t| t.to_string()).collect(),
            config: "/r/playwright.config.ts".into(),
            error: String::new(),
        }
    }

    fn reporters() -> Reporters {
        Reporters {
            playwright: "/s/p.cjs".into(),
            vitest: "/s/v.mjs".into(),
            jest: "/s/j.cjs".into(),
        }
    }

    #[test]
    fn playwright_leaves_out_only_what_passed_and_can_be_named() {
        let earlier = vec![
            rec("playwright", "", "a.spec.ts", &["opens"], "passed", false),
            rec("playwright", "", "a.spec.ts", &["closes"], "failed", false),
            rec("playwright", "", "b.spec.ts", &["group"], "passed", false),
            rec(
                "playwright",
                "",
                "b.spec.ts",
                &["group", "inner"],
                "failed",
                false,
            ),
            rec("playwright", "", "c.spec.ts", &["a › b"], "passed", false),
            rec("playwright", "", "d.spec.ts", &["slow"], "flaky", false),
        ];
        let d = Detected {
            kind: Kind::Playwright,
            needs_dashdash: false,
            script: None,
        };
        let e = Earlier {
            records: &earlier,
            complete: false,
            failed_only: true,
            list_path: Path::new("/s/list.txt"),
            jest_files: None,
        };
        let rw = rewrite(&d, &argv("npx playwright test"), &reporters(), Some(&e));
        assert_eq!(rw.files.len(), 1);
        assert_eq!(rw.files[0].1, "[] › a.spec.ts › opens\n");
        assert_eq!(
            rw.argv,
            argv("npx playwright test --test-list-invert /s/list.txt --pass-with-no-tests")
        );
        assert_eq!(rw.skipped.len(), 1);
        assert_eq!(rw.env["PW_TEST_REPORTER"], "/s/p.cjs");
    }

    #[test]
    fn vitest_leaves_out_files_that_passed_in_every_project() {
        let earlier = vec![
            rec("vitest", "node", "a.test.ts", &[], "passed", true),
            rec("vitest", "node", "a.test.ts", &["x"], "passed", false),
            rec("vitest", "node", "b[1].test.ts", &[], "passed", true),
            rec("vitest", "node", "c.test.ts", &[], "failed", true),
            rec("vitest", "renderer", "d.test.ts", &[], "passed", true),
            rec("vitest", "node", "d.test.ts", &[], "failed", true),
        ];
        let d = Detected {
            kind: Kind::Vitest,
            needs_dashdash: true,
            script: Some("test".into()),
        };
        let mut e = Earlier {
            records: &earlier,
            complete: true,
            failed_only: false,
            list_path: Path::new("/x"),
            jest_files: None,
        };
        let rw = rewrite(&d, &argv("npm test"), &reporters(), Some(&e));
        assert_eq!(
            rw.argv,
            argv(
                "npm test -- --reporter=default --reporter=/s/v.mjs --exclude=a.test.ts --exclude=b\\[1\\].test.ts --passWithNoTests"
            )
        );
        assert_eq!(rw.skipped.len(), 3);
        e.complete = false;
        let partial = rewrite(&d, &argv("npm test"), &reporters(), Some(&e));
        assert!(partial.skipped.is_empty());
        assert_eq!(partial.notes.len(), 1);
    }

    #[test]
    fn vitest_reruns_failed_tests_by_name_when_nothing_changed() {
        let earlier = vec![
            rec("vitest", "node", "a.test.ts", &[], "failed", true),
            rec(
                "vitest",
                "node",
                "a.test.ts",
                &["suite", "breaks (1)"],
                "failed",
                false,
            ),
            rec(
                "vitest",
                "node",
                "a.test.ts",
                &["suite", "works"],
                "passed",
                false,
            ),
            rec("vitest", "node", "b.test.ts", &[], "passed", true),
            rec("vitest", "node", "b.test.ts", &["fine"], "passed", false),
        ];
        let d = Detected {
            kind: Kind::Vitest,
            needs_dashdash: false,
            script: None,
        };
        let mut e = Earlier {
            records: &earlier,
            complete: true,
            failed_only: true,
            list_path: Path::new("/x"),
            jest_files: None,
        };
        let rw = rewrite(&d, &argv("vitest run"), &reporters(), Some(&e));
        assert_eq!(
            rw.argv,
            vec![
                "vitest",
                "run",
                "--reporter=default",
                "--reporter=/s/v.mjs",
                "a.test.ts",
                "-t",
                "(?:^| )(?:suite breaks \\(1\\))$"
            ]
        );
        assert_eq!(rw.skipped.len(), 3);
        // A file that failed with no failed test to name (it did not load) runs whole instead.
        let mut more = earlier.clone();
        more.push(rec("vitest", "node", "c.test.ts", &[], "failed", true));
        e.records = &more;
        let rw = rewrite(&d, &argv("vitest run"), &reporters(), Some(&e));
        assert!(!rw.argv.contains(&"-t".to_string()));
        assert!(rw.argv.contains(&"--exclude=b.test.ts".to_string()));
    }

    #[test]
    fn cargo_reruns_failed_tests_by_exact_name() {
        let earlier = vec![
            rec("cargo", "", "unit (x)", &["a::b"], "passed", false),
            rec("cargo", "", "unit (x)", &["a::c"], "failed", false),
            rec("cargo", "", "unit (y)", &["a::c"], "passed", false),
        ];
        let d = Detected {
            kind: Kind::Cargo,
            needs_dashdash: false,
            script: None,
        };
        let e = Earlier {
            records: &earlier,
            complete: true,
            failed_only: true,
            list_path: Path::new("/x"),
            jest_files: None,
        };
        let rw = rewrite(&d, &argv("cargo test --workspace"), &reporters(), Some(&e));
        assert_eq!(
            rw.argv,
            argv("cargo test --no-fail-fast --workspace -- --exact a::c")
        );
        assert_eq!(rw.skipped.len(), 1);
        let plain = rewrite(&d, &argv("cargo test -- --nocapture"), &reporters(), None);
        assert_eq!(plain.argv, argv("cargo test --no-fail-fast -- --nocapture"));
    }

    #[test]
    fn namesakes_in_one_file_keep_their_own_results() {
        let path =
            std::env::temp_dir().join(format!("momo-namesakes-{}.jsonl", std::process::id()));
        let line = |status: &str| {
            format!(
                r#"{{"runner":"vitest","project":"node","file":"a.test.ts","titles":["same"],"status":"{status}"}}"#
            )
        };
        fs::write(&path, format!("{}\n{}\n", line("passed"), line("failed"))).unwrap();
        let (records, _) = read_results(&path);
        let _ = fs::remove_file(&path);
        assert_eq!(records.len(), 2);
        assert_ne!(records[0].key, records[1].key);
        assert_eq!(records[1].status, "failed");
    }

    #[test]
    fn reads_cargo_test_lines() {
        let log = "     Running unittests src/lib.rs (target/debug/deps/x_y-1a2b)\n\nrunning 3 tests\ntest a::b ... ok\ntest a::c ... FAILED\ntest a::d ... ignored, slow\n   Doc-tests x\n\nrunning 1 test\ntest src/lib.rs - f (line 3) ... ok\n";
        let (r, complete) = cargo_results(log);
        assert!(complete);
        assert_eq!(r.len(), 4);
        assert_eq!(r[0].key, "cargo|unittests src/lib.rs (x_y)|a::b");
        assert_eq!(r[1].status, "failed");
        assert_eq!(r[2].status, "skipped");
        assert_eq!(r[3].key, "cargo|doc-tests x|src/lib.rs - f (line 3)");
        let (_, cut) = cargo_results(&log.replace("test src/lib.rs - f (line 3) ... ok\n", ""));
        assert!(!cut);
    }

    #[test]
    fn cargo_reads_split_results_from_the_parent_once() {
        let log = "Running unittests src/lib.rs (target/debug/deps/lib-1)
running 4 tests
test restore ...
running 1 test
test restore ... [child] retry
FAILED
failures:
    restore
test result: FAILED. 0 passed; 1 failed

FAILED
test cleanup ...
running 1 test
test cleanup ... ok
test result: ok. 1 passed; 0 failed

ok
test unchanged ... ok
test ignored ... ignored, slow
test result: FAILED. 2 passed; 1 failed; 1 ignored
Running tests/other.rs (target/debug/deps/other-2)
running 1 test
test restore ... [shell] message
another message
ok
test result: ok. 1 passed; 0 failed";
        let (records, complete) = cargo_results(log);
        assert!(!complete, "split lines cannot justify narrowing a rerun");
        let results: Vec<_> = records
            .iter()
            .map(|r| (r.key.as_str(), r.status.as_str()))
            .collect();
        assert_eq!(
            results,
            [
                ("cargo|unittests src/lib.rs (lib)|restore", "failed"),
                ("cargo|unittests src/lib.rs (lib)|cleanup", "passed"),
                ("cargo|unittests src/lib.rs (lib)|unchanged", "passed"),
                ("cargo|unittests src/lib.rs (lib)|ignored", "skipped"),
                ("cargo|tests/other.rs (other)|restore", "passed"),
            ]
        );
    }

    #[test]
    fn cargo_does_not_treat_child_success_or_a_duplicate_as_a_parent_pass() {
        let log = "running 2 tests
test restore ...
running 1 test
test restore ... ok
test result: ok. 1 passed; 0 failed
FAILED
test restore ... ok
test result: FAILED. 1 passed; 1 failed";
        let (records, complete) = cargo_results(log);
        assert!(!complete);
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].status, "failed");
        let cut = log.split_once("\nFAILED").unwrap().0;
        assert_eq!(cargo_results(cut), (vec![], false));
        let duplicate = "running 2 tests\ntest a ... ok\ntest a ... ok";
        let (records, complete) = cargo_results(duplicate);
        assert!(!complete);
        assert_eq!(records.len(), 1);
    }

    #[test]
    fn cargo_omits_conflicting_or_unterminated_split_outcomes() {
        for tail in [
            "FAILED\nok\ntest result: ok. 1 passed",
            "ok\nFAILED\nfailures:",
            "ok\n",
            "FAILED\n",
        ] {
            let log = format!("running 1 test\ntest foo ... log\n{tail}");
            assert_eq!(cargo_results(&log), (vec![], false), "{tail:?}");
        }
    }

    #[test]
    fn cargo_split_pass_cannot_hide_the_next_failure_or_prove_completeness() {
        let log = "running 1 test\ntest a ... [log]\nok\nrunning 1 test\ntest b ... FAILED";
        let (records, complete) = cargo_results(log);
        assert!(!complete);
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].status, "passed");
        assert_eq!(records[1].status, "failed");
    }

    #[test]
    fn cargo_split_results_stop_at_test_and_report_boundaries() {
        let log = "test setup ... log
ok
running 5 tests
ok
FAILED
test interrupted ... logging
ok then
FAILED to open
test actual ... ok
test cut ...
failures:
FAILED
test result: FAILED. 1 passed; 4 failed
test stray ... logging
ok
Doc-tests example
running 1 test
test missing ... logging
Running tests/other.rs (other-1)
ok";
        let (records, complete) = cargo_results(log);
        assert!(!complete);
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].titles, ["actual"]);
    }
}
