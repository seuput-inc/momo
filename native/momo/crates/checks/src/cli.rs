//! The local commands of the `momo` CLI: they work without a running Momo, so a plain shell script, CI or
//! another agent CLI uses them the same way.
//!
//! - `momo run --heavy [--all] [--] CMD [ARG…]`: runs CMD with this computer's heavy admission policy; exits
//!   with CMD's code.
//! - `momo heavy limit off|auto`: skips or restores the heavy slot and free-space checks before work starts.
//! - `momo heavy status [--json]`: the admission policy, slots, holders and queue.
//! - `momo heavy hold [--all]`: prints `held <slots> pid <pid>` or `held reused` and waits for stdin to close.
//!   Without a slot or an inherited hold, it prints `unlimited` and exits.
//! - `momo check [--full] [--light] [--release] [--] CMD [ARG…]`, `check status|attach|cancel`: see `check.rs`.
//! - `momo check affected [BASE] [--run] [--dependents] [--json]`: the tests a change reaches, see `affected.rs`.
//! - `momo checks wait [ID]`, `checks status`: see `board.rs`.

use std::io::{self, BufRead, Write};

use crate::heavy::{self, HELD_ENV, Owner, Pool, Waiting};
use crate::sys::child_command;

pub const EXIT_FAILED: i32 = 1;
pub const EXIT_USAGE: i32 = 2;
/// A command that could not start, as a shell reports it.
pub const EXIT_NOT_STARTED: i32 = 127;

/// One form of a local command: its action word (empty: the command takes none), its positionals and its flags.
/// The parser (`parse_local`) reads exactly these, so `momo agent-context` and what the command accepts are one table.
#[derive(Debug)]
pub struct LocalForm {
    pub action: &'static str,
    /// `CMD`, `ID`, `off|auto` (one of these words), `[ID]` (optional), `[ARG...]` (any number).
    pub positionals: &'static [&'static str],
    /// Boolean flags, without their `--`.
    pub flags: &'static [&'static str],
    /// The flags come first and the first positional (or `--`) ends them: the rest is a command and its arguments.
    pub command_tail: bool,
}

const fn form(
    action: &'static str,
    positionals: &'static [&'static str],
    flags: &'static [&'static str],
) -> LocalForm {
    LocalForm {
        action,
        positionals,
        flags,
        command_tail: false,
    }
}

const fn command_form(
    action: &'static str,
    positionals: &'static [&'static str],
    flags: &'static [&'static str],
) -> LocalForm {
    LocalForm {
        action,
        positionals,
        flags,
        command_tail: true,
    }
}

/// One local command as `momo help` and `momo agent-context` describe it, and as `parse_local` reads it.
pub struct LocalSpec {
    pub name: &'static str,
    pub usage: &'static str,
    pub summary: &'static str,
    pub forms: &'static [LocalForm],
    /// `(code, meaning)`: every exit the command has (`0..255`: the exit of the command it runs).
    pub exit_codes: &'static [(&'static str, &'static str)],
    /// The `momo help` lines, after the name.
    pub help: &'static str,
}

impl LocalSpec {
    /// Its action words, in the table's order.
    pub fn actions(&self) -> Vec<&'static str> {
        self.forms
            .iter()
            .map(|form| form.action)
            .filter(|action| !action.is_empty())
            .collect()
    }

    /// Every flag of any of its forms, once, in the table's order.
    pub fn flags(&self) -> Vec<&'static str> {
        let mut flags: Vec<&'static str> = Vec::new();
        for flag in self.forms.iter().flat_map(|form| form.flags) {
            if !flags.contains(flag) {
                flags.push(flag);
            }
        }
        flags
    }
}

const USUAL_EXITS: &[(&str, &str)] = &[("0", "ok"), ("1", "failed"), ("2", "usage")];

pub const LOCAL_SPECS: &[LocalSpec] = &[
    LocalSpec {
        name: "run",
        usage: "run --heavy [--all] [--fresh-admission] [--] CMD [ARG...]",
        summary: "Run CMD under this computer's heavy limit; exits with CMD's code.",
        forms: &[command_form(
            "",
            &["CMD", "[ARG...]"],
            &["heavy", "all", "fresh-admission"],
        )],
        exit_codes: &[
            ("0..255", "CMD's own exit code"),
            ("1", "no heavy slot could be taken"),
            ("2", "usage"),
            ("127", "CMD could not start"),
        ],
        help: concat!(
            "`run --heavy [--all] [--] CMD [ARG...]`: run CMD under this computer's heavy limit (all slots with --all).\n",
            "            Add --fresh-admission for a separate operation that must take its own lease.\n",
            "            To reserve expected writes, set MOMO_WRITE_BYTES to a JSON object mapping absolute output paths to incremental bytes.\n",
        ),
    },
    LocalSpec {
        name: "heavy",
        usage: "heavy limit off|auto | heavy status [--json] | heavy hold [--all]",
        summary: "This computer's heavy-work admission: limit, status, hold.",
        forms: &[
            form("limit", &["off|auto"], &[]),
            form("status", &[], &["json"]),
            form("hold", &[], &["all"]),
        ],
        exit_codes: USUAL_EXITS,
        help: concat!(
            "`heavy limit off|auto` disables or restores this computer's slot and free-space checks before work starts.\n",
            "            `heavy status [--json]` shows the limit, slots and queue. `heavy hold [--all]` holds slots until stdin closes\n",
            "            or prints `unlimited` if no slot is required.\n",
        ),
    },
    LocalSpec {
        name: "check",
        usage: "check [--full] [--light] [--release] [--] CMD [ARG...] | check status [ID] [--all] [--json] | check attach [ID] | check cancel ID | check affected [BASE] [--run] [--dependents] [--json]",
        summary: "Run a test suite or check, reusing only results whose inputs are unchanged.",
        forms: &[
            command_form("", &["CMD", "[ARG...]"], &["full", "light", "release"]),
            form("status", &["[ID]"], &["all", "json"]),
            form("attach", &["[ID]"], &[]),
            form("cancel", &["ID"], &[]),
            form("affected", &["[BASE]"], &["run", "dependents", "json"]),
        ],
        exit_codes: &[
            ("0", "passed"),
            ("1", "failed, or the check's own nonzero exit code"),
            ("2", "usage"),
            ("4", "passed while its inputs changed: no judgment"),
            ("130", "cancelled"),
        ],
        help: concat!(
            "`check [--full] [--light] [--release] [--] CMD [ARG...]`: run a test suite or check, reusing only results\n",
            "            whose inputs are unchanged; survives Momo restarts. `check status [ID] [--all] [--json]`,\n",
            "            `check attach [ID]`, `check cancel ID`.\n",
            "            `check affected [BASE] [--run] [--dependents] [--json]` picks the tests this checkout's changes since\n",
            "            BASE reach (cargo -p, vitest related, jest, pytest, go test); --run runs each as a check and takes no --json.\n",
        ),
    },
    LocalSpec {
        name: "keep",
        usage: "keep start DIR | keep cancel DIR",
        summary: "Run the command DIR/spec.json names so it outlives the caller and Momo.",
        forms: &[form("start", &["DIR"], &[]), form("cancel", &["DIR"], &[])],
        exit_codes: USUAL_EXITS,
        help: concat!(
            "`keep start DIR` runs the command DIR/spec.json names so it outlives the caller and Momo (output in\n",
            "            DIR/output.log, exit code in DIR/exit); `keep cancel DIR` ends it.\n",
        ),
    },
    LocalSpec {
        name: "checks",
        usage: "checks wait [ID] | checks status",
        summary: "A check run's judgment as JSON (wait), or this computer's pool and runs (status).",
        forms: &[form("wait", &["[ID]"], &[]), form("status", &[], &[])],
        exit_codes: &[
            ("0", "green"),
            ("1", "red"),
            ("2", "usage"),
            (
                "4",
                "unknown: still running, cancelled, killed, or a pass whose inputs changed",
            ),
        ],
        help: concat!(
            "`checks wait [ID]` blocks until a check run ends, then prints its judgment as JSON: verdict, each failed\n",
            "            test with its first error, known flaky or not, what to do next (exit 0 green, 1 red, 4 unknown).\n",
            "            `checks status` prints this computer's heavy pool and check runs, with who started each, as JSON.\n",
        ),
    },
];

/// The local commands' lines of `momo help`.
pub fn help() -> String {
    LOCAL_SPECS
        .iter()
        .map(|spec| format!("  {:<10}{}", spec.name, spec.help))
        .collect()
}

/// A local command's arguments as its form reads them.
#[derive(Debug)]
pub struct Parsed {
    pub form: &'static LocalForm,
    flags: Vec<&'static str>,
    pub positionals: Vec<String>,
}

impl Parsed {
    pub fn has(&self, flag: &str) -> bool {
        self.flags.contains(&flag)
    }

    pub fn positional(&self, at: usize) -> Option<&str> {
        self.positionals.get(at).map(String::as_str)
    }
}

/// `rest` (after the command's name) read by `name`'s table: its form, flags and positionals, or the usage error.
/// `None` when no local command has that name.
pub fn parse_local(name: &str, rest: &[String]) -> Option<Result<Parsed, String>> {
    let spec = LOCAL_SPECS.iter().find(|spec| spec.name == name)?;
    Some(parse_form(spec, rest))
}

/// The form `rest` names by its first word (else the form without one), and the words after that word.
fn form_of<'r>(
    spec: &'static LocalSpec,
    rest: &'r [String],
) -> Option<(&'static LocalForm, &'r [String])> {
    let first = rest.first().map(String::as_str);
    match spec
        .forms
        .iter()
        .find(|form| !form.action.is_empty() && Some(form.action) == first)
    {
        Some(form) => Some((form, &rest[1..])),
        None => spec
            .forms
            .iter()
            .find(|form| form.action.is_empty())
            .map(|form| (form, rest)),
    }
}

/// Whether `name rest` asks for its answer as JSON: its form has `--json` and it is among that form's own words. A
/// form that runs a command (`check CMD --json`) has none, so a `--json` there is the command's.
pub fn wants_json(name: &str, rest: &[String]) -> bool {
    LOCAL_SPECS
        .iter()
        .find(|spec| spec.name == name)
        .and_then(|spec| form_of(spec, rest))
        .is_some_and(|(form, words)| {
            // The table's own `json` flag, read as the parser reads it.
            !form.command_tail
                && form.flags.contains(&"json")
                && words.iter().any(|w| w.strip_prefix("--") == Some("json"))
        })
}

fn parse_form(spec: &'static LocalSpec, rest: &[String]) -> Result<Parsed, String> {
    let Some((form, rest)) = form_of(spec, rest) else {
        return Err(format!("{} takes {}", spec.name, spec.actions().join(", ")));
    };
    let label = if form.action.is_empty() {
        spec.name.to_owned()
    } else {
        format!("{} {}", spec.name, form.action)
    };
    // A flag this form lists, `None` for a word, or the refusal of any other option.
    let known = |arg: &str| -> Result<Option<&'static str>, String> {
        if arg == "-" || !arg.starts_with('-') {
            return Ok(None);
        }
        arg.strip_prefix("--")
            .and_then(|flag| form.flags.iter().find(|known| **known == flag))
            .map(|known| Some(*known))
            .ok_or_else(|| format!("{label}: unknown option {arg}"))
    };
    let mut flags = Vec::new();
    let mut positionals = Vec::new();
    let mut at = 0;
    while at < rest.len() {
        if form.command_tail && rest[at] == "--" {
            at += 1;
            break;
        }
        match known(&rest[at])? {
            Some(flag) => flags.push(flag),
            None if form.command_tail => break,
            None => positionals.push(rest[at].clone()),
        }
        at += 1;
    }
    if form.command_tail {
        positionals.extend_from_slice(&rest[at..]);
    }
    let required = form
        .positionals
        .iter()
        .filter(|name| !name.starts_with('['))
        .count();
    let unbounded = form.positionals.iter().any(|name| name.ends_with("...]"));
    if positionals.len() < required {
        return Err(format!(
            "{label} needs {} (momo {})",
            form.positionals[positionals.len()],
            spec.usage
        ));
    }
    if !unbounded && positionals.len() > form.positionals.len() {
        return Err(format!(
            "{label} takes {}",
            if form.positionals.is_empty() {
                "no arguments".to_owned()
            } else {
                form.positionals.join(" ")
            }
        ));
    }
    for (name, value) in form.positionals.iter().zip(&positionals) {
        if name.contains('|')
            && !name.starts_with('[')
            && !name.split('|').any(|word| word == value)
        {
            return Err(format!("{label} takes {}", name.replace('|', " or ")));
        }
    }
    Ok(Parsed {
        form,
        flags,
        positionals,
    })
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

/// Runs a local command; `None` when `argv` names none, so the caller goes on with the control commands.
pub fn dispatch(argv: &[String]) -> Option<i32> {
    let (name, rest) = argv.split_first()?;
    // The detached runners' own entry points, which only this binary starts.
    match (name.as_str(), rest.first().map(String::as_str), rest.get(1)) {
        ("check", Some("--spawn"), id) => {
            return Some(id.map_or(EXIT_USAGE, |id| crate::check::spawn_runner(id)));
        }
        ("check", Some("--runner"), id) => {
            return Some(id.map_or(EXIT_USAGE, |id| crate::check::run_runner(id)));
        }
        ("keep", Some("--runner"), _) => return Some(crate::keep::command(rest)),
        _ => {}
    }
    let parsed = match parse_local(name, rest)? {
        Ok(parsed) => parsed,
        Err(message) => {
            return Some(refuse(
                wants_json(name, rest),
                EXIT_USAGE,
                "bad_arguments",
                &message,
                &[(&["momo", "help", name.as_str()], "This command's usage.")],
            ));
        }
    };
    match name.as_str() {
        "run" => Some(run(&parsed)),
        "heavy" => Some(heavy_command(&parsed)),
        "check" => Some(check_command(&parsed)),
        "keep" => Some(crate::keep::command(rest)),
        "checks" => Some(checks_command(&parsed)),
        _ => None,
    }
}

fn checks_command(parsed: &Parsed) -> i32 {
    match parsed.form.action {
        "status" => match hold_pool() {
            Ok(pool) => crate::board::status(&pool),
            Err(e) => {
                eprintln!("momo: {e}");
                EXIT_FAILED
            }
        },
        _ => crate::board::wait(parsed.positional(0)),
    }
}

fn check_command(parsed: &Parsed) -> i32 {
    match parsed.form.action {
        "status" => {
            crate::check::status(parsed.positional(0), parsed.has("all"), parsed.has("json"))
        }
        "attach" => crate::check::attach(parsed.positional(0)),
        "cancel" => crate::check::cancel(parsed.positional(0).unwrap_or_default()),
        "affected" => crate::affected::command(
            parsed.positional(0),
            parsed.has("run"),
            parsed.has("dependents"),
            parsed.has("json"),
        ),
        _ => crate::check::start(crate::check::Start {
            argv: parsed.positionals.clone(),
            full: parsed.has("full"),
            light: parsed.has("light"),
            release: parsed.has("release"),
        }),
    }
}

/// The program Windows would start for `name`: a path as given, else the first match on `PATH` with each of
/// `PATHEXT`'s extensions, so a `.cmd` shim (npm, bunx) is found and run through cmd.
#[cfg(windows)]
pub fn resolve_windows(
    name: &str,
    env: &std::collections::BTreeMap<String, String>,
) -> Option<std::path::PathBuf> {
    use std::path::{Path, PathBuf};
    let get = |k: &str| {
        env.iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(k))
            .map(|(_, v)| v.clone())
    };
    let exts: Vec<String> = get("PATHEXT")
        .unwrap_or_else(|| ".COM;.EXE;.BAT;.CMD".into())
        .split(';')
        .filter(|e| !e.is_empty())
        .map(str::to_string)
        .collect();
    let candidates = |base: PathBuf| -> Option<PathBuf> {
        if base.extension().is_some() && base.is_file() {
            return Some(base);
        }
        exts.iter()
            .map(|e| PathBuf::from(format!("{}{e}", base.display())))
            .find(|p| p.is_file())
    };
    if name.contains(['/', '\\']) || Path::new(name).is_absolute() {
        return candidates(PathBuf::from(name));
    }
    get("PATH")?
        .split(';')
        .filter(|d| !d.is_empty())
        .find_map(|dir| candidates(Path::new(dir).join(name)))
}

/// A local command that cannot do what it was asked: the message on stderr and, when `--json` was asked for, the same
/// refusal every `momo` command prints with `--json` on stdout (`{ok:false,error:{code,message,reason,nextSteps}}`).
/// `exit` is kept: 2 for usage (code `usage`), else 1 (code `failed`).
pub(crate) fn refuse(
    json: bool,
    exit: i32,
    reason: &str,
    message: &str,
    next: &[(&[&str], &str)],
) -> i32 {
    eprintln!("momo: {message}");
    if json {
        let steps: Vec<serde_json::Value> = next
            .iter()
            .map(|(argv, why)| serde_json::json!({ "argv": argv, "why": why }))
            .collect();
        let shown = serde_json::json!({ "ok": false, "error": {
            "code": if exit == EXIT_USAGE { "usage" } else { "failed" },
            "message": message,
            "reason": reason,
            "nextSteps": steps,
        } });
        let _ = writeln!(io::stdout().lock(), "{shown}");
    }
    exit
}

fn usage(message: &str) -> i32 {
    eprintln!("momo: {message}\nRun `momo help` for the commands.");
    EXIT_USAGE
}

fn hold_pool() -> io::Result<Pool> {
    let mut pool = Pool::machine(&env)?;
    let here = std::env::current_dir().unwrap_or_else(|_| std::env::temp_dir());
    pool.volumes = heavy::Volumes::of_hold(&here, &env)?;
    Ok(pool)
}

fn run_pool(command: &[String], install: bool) -> io::Result<Pool> {
    let here = std::env::current_dir().unwrap_or_else(|_| std::env::temp_dir());
    let volumes = heavy::Volumes::of_work(&here, command, &env);
    if install {
        return Pool::install(&env, volumes);
    }
    let mut pool = Pool::machine(&env)?;
    pool.volumes = volumes;
    Ok(pool)
}

fn cwd() -> String {
    std::env::current_dir()
        .map(|d| d.display().to_string())
        .unwrap_or_default()
}

fn minutes(ms: u64) -> String {
    let s = ms / 1000;
    if s < 60 {
        format!("{s}s")
    } else {
        format!("{}m{:02}s", s / 60, s % 60)
    }
}

fn wait_line(w: &Waiting, size: usize, weight: usize, kind: &str) -> String {
    if let Some(reason) = w.pressure
        && w.ahead == 0
        && size.saturating_sub(w.holders.len()) >= weight
    {
        return format!(
            "momo: waiting before starting {kind} work: {}\n",
            reason.label()
        );
    }
    if !w.low_disk.is_empty() {
        let disks: Vec<String> = w
            .low_disk
            .iter()
            .map(|d| {
                format!(
                    "{} free on {} (needs {})",
                    crate::watch::gb(d.free),
                    d.path,
                    crate::watch::gb(d.need)
                )
            })
            .collect();
        return format!(
            "momo: waiting for disk space before starting {kind} work: {}; work already running goes on\n",
            disks.join(", ")
        );
    }
    let now = heavy::now_ms();
    let holders: Vec<String> = w
        .holders
        .iter()
        .map(|o| {
            format!(
                "{} (pid {}, {} ago)",
                o.command,
                o.pid,
                minutes(now.saturating_sub(o.since))
            )
        })
        .collect();
    let (sep, pressure) = w.pressure.map_or(("", ""), |reason| ("; ", reason.label()));
    format!(
        "momo: waiting for a {kind} slot; {} ahead in the queue{sep}{pressure}; held by {}\n",
        w.ahead,
        if holders.is_empty() {
            "nobody yet".into()
        } else {
            holders.join(", ")
        }
    )
}

/// Takes slots for `label`, printing the wait line when it has to wait.
fn take(pool: Pool, all: bool, kind: &str, label: &str) -> io::Result<heavy::Lease> {
    let weight = if all { pool.size } else { 1 };
    let lease = pool.acquire(
        weight,
        Owner {
            pid: std::process::id(),
            run_id: None,
            session: crate::check::session_tag(),
            command: label.chars().take(200).collect(),
            cwd: cwd(),
            since: 0,
            weight,
        },
        |w| eprint!("{}", wait_line(w, pool.size, weight, kind)),
    )?;
    if lease.has_slots() && lease.waited.as_secs() >= 1 {
        eprintln!(
            "momo: {kind} slot taken after {}",
            minutes(lease.waited.as_millis() as u64)
        );
    }
    Ok(lease)
}

/// Whether an ancestor already holds a slot for this command.
fn held_by_ancestor() -> bool {
    env(HELD_ENV)
        .and_then(|v| v.trim().parse::<u32>().ok())
        .is_some_and(crate::sys::alive)
}

/// Only the managed dependency install gets a separate queue. A setup hook can also run a build,
/// and --fresh-admission on its own still asks for a new machine lease.
fn worktree_install(parsed: &Parsed, hook: Option<&str>) -> bool {
    hook == Some("setup")
        && parsed.has("fresh-admission")
        && !parsed.has("all")
        && matches!(parsed.positionals.as_slice(), [exe, run, script]
            if std::path::Path::new(exe).file_stem().is_some_and(|s| s == "bun")
                && run == "run" && script == "worktree:install")
}

fn run(parsed: &Parsed) -> i32 {
    let (fresh, all) = (parsed.has("fresh-admission"), parsed.has("all"));
    let command = &parsed.positionals;
    if !parsed.has("heavy") {
        return usage("run needs --heavy (run --heavy [--all] [--] CMD [ARG...])");
    }
    let line = command.join(" ");
    let install = worktree_install(parsed, env("MOMO_HOOK").as_deref());
    // A managed install starts after checkout admission ended; never reuse the invoking session's lease.
    let lease = if !fresh && held_by_ancestor() {
        None
    } else {
        // Only the queue wait counts against a worker's admission allowance.
        // Closing the file (including on process death) resumes its hook clock.
        let _waiting = fresh
            .then(|| std::env::var_os("MOMO_SETUP_ADMISSION"))
            .flatten()
            .and_then(|path| std::fs::File::open(path).ok())
            .filter(|file| file.lock_shared().is_ok());
        let kind = if install { "setup" } else { "heavy" };
        match run_pool(command, install).and_then(|pool| take(pool, all, kind, &line)) {
            Ok(lease) => Some(lease),
            Err(e) => {
                eprintln!("momo: cannot take a {kind} slot: {e}");
                return EXIT_FAILED;
            }
        }
    };
    let code = run_holding(command, lease.as_ref(), install);
    drop(lease);
    code
}

/// `pid` and every process under it now (`ps`'s parent links), deepest first; a descendant that left its parent
/// (a daemon) is not seen.
#[cfg(unix)]
pub fn tree(pid: u32) -> Vec<u32> {
    let out = child_command("ps")
        .args(["-A", "-o", "pid=,ppid="])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    let pairs: Vec<(u32, u32)> = out
        .lines()
        .filter_map(|l| {
            let mut w = l.split_whitespace();
            Some((w.next()?.parse().ok()?, w.next()?.parse().ok()?))
        })
        .collect();
    let mut all = vec![pid];
    let mut at = 0;
    while at < all.len() {
        let parent = all[at];
        all.extend(
            pairs
                .iter()
                .filter(|(_, pp)| *pp == parent)
                .map(|(p, _)| *p),
        );
        at += 1;
    }
    all.reverse();
    all
}

/// Ends `pid` and what it started (on Windows its tree): SIGTERM to each, then SIGKILL after `grace` to what is left.
/// A shell wrapper's children are its own processes, not the wrapper, so each is signalled.
pub fn stop_process(pid: u32, grace: std::time::Duration) {
    #[cfg(unix)]
    {
        let first = tree(pid);
        for p in &first {
            crate::sys::signal(*p, libc::SIGTERM);
            crate::sys::signal(*p, libc::SIGCONT);
        }
        let until = std::time::Instant::now() + grace;
        while std::time::Instant::now() < until && first.iter().any(|p| crate::sys::alive(*p)) {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        // Read the tree again: a process may have started children meanwhile.
        let mut left = tree(pid);
        left.extend(first.into_iter().filter(|p| crate::sys::alive(*p)));
        for p in left {
            crate::sys::signal(p, libc::SIGKILL);
        }
    }
    #[cfg(windows)]
    {
        let _ = grace;
        let _ = child_command("taskkill")
            .args(["/T", "/F", "/PID", &pid.to_string()])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
}

/// Runs `command` to its end while this process holds its slots; SIGTERM and SIGHUP sent to this process are passed
/// on to it, so the holder never gives its slot back before the command ended. Its volumes are watched while it runs
/// (`watch.rs`), and output going to a pipe or file (an agent, a log) is capped; a terminal sees all of it.
fn run_holding(command: &[String], lease: Option<&heavy::Lease>, install: bool) -> i32 {
    use std::io::IsTerminal;
    use std::process::Stdio;
    let mut child = child_command(&command[0]);
    child.args(&command[1..]);
    if let Some(lease) = lease {
        // An install lease cannot cover a nested build. Also clear any inherited machine holder.
        if lease.has_slots() && !install {
            child.env(HELD_ENV, std::process::id().to_string());
        } else {
            child.env_remove(HELD_ENV);
        }
    }
    let cap_out = !io::stdout().is_terminal();
    let cap_err = !io::stderr().is_terminal();
    if cap_out {
        child.stdout(Stdio::piped());
    }
    if cap_err {
        child.stderr(Stdio::piped());
    }
    #[cfg(unix)]
    let held = match crate::sys::HeldSignals::block() {
        Ok(held) => held,
        Err(e) => {
            eprintln!("momo: {e}");
            return EXIT_FAILED;
        }
    };
    #[cfg(unix)]
    crate::sys::child_defaults(&mut child, false);
    let mut spawned = match child.spawn() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("momo: cannot start {}: {e}", command[0]);
            return EXIT_NOT_STARTED;
        }
    };
    let pid = spawned.id();
    #[cfg(unix)]
    std::thread::spawn(move || {
        loop {
            let signal = held.wait();
            // The terminal's Ctrl-C reaches the command's group already; a kill aimed at this process is passed on.
            if signal != libc::SIGINT {
                crate::sys::signal(pid, signal);
                if signal == libc::SIGTERM || signal == libc::SIGHUP {
                    crate::sys::signal(pid, libc::SIGCONT);
                }
            }
        }
    });
    let here = std::env::current_dir().unwrap_or_else(|_| std::env::temp_dir());
    #[cfg(unix)]
    let pause_control = {
        let paused_pids = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u32>::new()));
        let pause_list = paused_pids.clone();
        let resume_list = paused_pids;
        Some(crate::watch::PauseControl {
            pause: Box::new(move || {
                let mut pids = tree(pid);
                // Pause parent before descendants so it stops spawning new children while freezing.
                pids.reverse();
                for p in &pids {
                    crate::sys::signal(*p, libc::SIGSTOP);
                }
                if let Ok(mut guard) = pause_list.lock() {
                    *guard = pids;
                }
            }),
            resume: Box::new(move || {
                let mut pids = tree(pid);
                if let Ok(mut guard) = resume_list.lock() {
                    pids.extend(guard.drain(..));
                }
                pids.sort_unstable();
                pids.dedup();
                for p in pids {
                    crate::sys::signal(p, libc::SIGCONT);
                }
            }),
        })
    };
    #[cfg(not(unix))]
    let pause_control = None;
    let watch = crate::watch::Watch::start_with_pause(
        heavy::Volumes::of_work(&here, command, &env),
        None,
        |line| eprintln!("momo: {line}"),
        Some(Box::new(move || stop_process(pid, crate::watch::GRACE))),
        pause_control,
    );
    let out = std::sync::Arc::new(crate::watch::Capped::new(io::stdout()));
    let err = std::sync::Arc::new(crate::watch::Capped::new(io::stderr()));
    let mut pumps = Vec::new();
    if let Some(from) = spawned.stdout.take() {
        let to = out.clone();
        pumps.push(std::thread::spawn(move || to.pump(from)));
    }
    if let Some(from) = spawned.stderr.take() {
        let to = err.clone();
        pumps.push(std::thread::spawn(move || to.pump(from)));
    }
    let status = spawned.wait();
    for pump in pumps {
        let _ = pump.join();
    }
    out.finish();
    err.finish();
    drop(watch);
    #[cfg(unix)]
    return exit_code(status);
    #[cfg(not(unix))]
    status.ok().and_then(|s| s.code()).unwrap_or(EXIT_FAILED)
}

#[cfg(unix)]
pub fn exit_code(status: io::Result<std::process::ExitStatus>) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    match status {
        Ok(s) => s
            .code()
            .or_else(|| s.signal().map(|n| 128 + n))
            .unwrap_or(EXIT_FAILED),
        Err(_) => EXIT_FAILED,
    }
}

fn heavy_command(parsed: &Parsed) -> i32 {
    match parsed.form.action {
        "limit" => {
            let limited = parsed.positional(0) == Some("auto");
            match hold_pool().and_then(|pool| pool.set_admission_limited(limited)) {
                Ok(()) => 0,
                Err(e) => {
                    eprintln!("momo: cannot set the heavy limit: {e}");
                    EXIT_FAILED
                }
            }
        }
        "status" => {
            let json = parsed.has("json");
            let pool = match hold_pool() {
                Ok(p) => p,
                Err(e) => {
                    return refuse(
                        json,
                        EXIT_FAILED,
                        "heavy_pool_unreadable",
                        &format!("cannot read this computer's heavy pool: {e}"),
                        &[(
                            &["momo", "checks", "status"],
                            "This computer's pool and check runs.",
                        )],
                    );
                }
            };
            let status = pool.status();
            let mut out = io::stdout().lock();
            if json {
                let _ = writeln!(
                    out,
                    "{}",
                    serde_json::to_string(&status).unwrap_or_default()
                );
                return 0;
            }
            let now = heavy::now_ms();
            let busy = status.slots.iter().filter(|s| s.held).count();
            if status.admission_limited {
                let _ = writeln!(
                    out,
                    "{busy}/{} heavy slots in use ({})",
                    status.size, status.dir
                );
            } else {
                let _ = writeln!(
                    out,
                    "Heavy limit off; {busy} slots still held ({})",
                    status.dir
                );
            }
            for slot in &status.slots {
                match (&slot.owner, slot.held) {
                    (Some(o), _) => {
                        let _ = writeln!(
                            out,
                            "  slot {}: {} (pid {}, {} ago, {})",
                            slot.slot,
                            o.command,
                            o.pid,
                            minutes(now.saturating_sub(o.since)),
                            o.cwd
                        );
                    }
                    (None, true) => {
                        let _ = writeln!(out, "  slot {}: held", slot.slot);
                    }
                    (None, false) if !status.admission_limited => {}
                    (None, false) => {
                        let _ = writeln!(out, "  slot {}: free", slot.slot);
                    }
                }
            }
            if !status.queue.is_empty() {
                let pids: Vec<String> = status.queue.iter().map(u32::to_string).collect();
                let _ = writeln!(out, "  waiting: {}", pids.join(", "));
            }
            for d in &status.disk {
                let _ = writeln!(
                    out,
                    "  disk {}: {} free of {}{}",
                    d.path,
                    crate::watch::gb(d.free),
                    crate::watch::gb(d.total),
                    if status.admission_limited && d.low() {
                        format!(
                            "; under the {} new heavy work needs, so it waits",
                            crate::watch::gb(d.need)
                        )
                    } else {
                        String::new()
                    }
                );
            }
            0
        }
        _ => {
            let all = parsed.has("all");
            // Inside a command that already holds (`run --heavy`, another hold whose pid the holder exported), the
            // outer lease covers it: taking another slot would wait on itself where the pool has one.
            let lease = if held_by_ancestor() {
                None
            } else {
                let label = env("MOMO_HEAVY_LABEL").unwrap_or_else(|| "heavy hold".into());
                match hold_pool().and_then(|pool| take(pool, all, "heavy", &label)) {
                    Ok(lease) => Some(lease),
                    Err(e) => {
                        eprintln!("momo: cannot take a heavy slot: {e}");
                        return EXIT_FAILED;
                    }
                }
            };
            {
                // The pid is what the holder exports as `MOMO_HEAVY_HELD` to the work it runs under this hold.
                let mut out = io::stdout().lock();
                let _ = match &lease {
                    Some(lease) if !lease.has_slots() => {
                        let _ = writeln!(out, "unlimited");
                        return 0;
                    }
                    Some(lease) => {
                        let slots: Vec<String> =
                            lease.slots().iter().map(usize::to_string).collect();
                        writeln!(out, "held {} pid {}", slots.join(","), std::process::id())
                    }
                    None => writeln!(out, "held reused"),
                };
                let _ = out.flush();
            }
            // The hold does not know its holder's command, so it can only warn (its holder shows stderr).
            let here = std::env::current_dir().unwrap_or_else(|_| std::env::temp_dir());
            let _watch = lease.as_ref().and_then(|_| {
                let volumes = heavy::Volumes::of_hold(&here, &env).ok()?;
                Some(crate::watch::Watch::start(
                    volumes,
                    None,
                    |line| eprintln!("momo: {line}"),
                    None,
                ))
            });
            // Holds until stdin ends: the holder closed it, or died.
            let mut sink = Vec::new();
            let stdin = io::stdin();
            let mut lock = stdin.lock();
            while lock.read_until(b'\n', &mut sink).is_ok_and(|n| n > 0) {
                sink.clear();
            }
            drop(lease);
            0
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn a_full_pool_names_the_holder_even_under_host_load() {
        let waiting = Waiting {
            ahead: 0,
            holders: vec![Owner {
                command: "builder".into(),
                pid: 17,
                since: 0,
                cwd: String::new(),
                weight: 1,
                run_id: None,
                session: None,
            }],
            low_disk: vec![],
            pressure: Some(heavy::WaitReason::HostLoad),
        };
        let full = wait_line(&waiting, 1, 1, "heavy");
        assert!(full.starts_with("momo: waiting for a heavy slot;"));
        assert!(full.contains("high host load; held by builder"));
        assert_eq!(
            wait_line(&waiting, 2, 1, "heavy"),
            "momo: waiting before starting heavy work: high host load\n"
        );
        let install = Waiting {
            pressure: Some(heavy::WaitReason::ReservedVolume),
            ..waiting
        };
        assert_eq!(
            wait_line(&install, 2, 1, "setup"),
            "momo: waiting before starting setup work: write volume reserved by another job\n"
        );
    }

    #[test]
    fn a_stop_ends_a_shell_wrapper_and_the_writer_it_started() {
        // A wrapper that ignores SIGTERM and a background writer under it: both must be gone.
        let mut wrapper = child_command("sh")
            .args(["-c", "trap '' TERM; sleep 60 & echo $! ; wait"])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        let mut out = std::io::BufReader::new(wrapper.stdout.take().unwrap());
        std::io::BufRead::read_line(&mut out, &mut line).unwrap();
        let writer: u32 = line.trim().parse().unwrap();
        let reaper = std::thread::spawn(move || wrapper.wait());
        let started = Instant::now();
        stop_process(reaper_pid(&reaper, writer), Duration::from_millis(300));
        let until = Instant::now() + Duration::from_secs(5);
        while crate::sys::alive(writer) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!crate::sys::alive(writer), "the writer survived");
        assert!(reaper.join().unwrap().is_ok());
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    /// The wrapper's pid: the parent of the writer it started.
    fn reaper_pid<T>(_: &std::thread::JoinHandle<T>, writer: u32) -> u32 {
        let out = child_command("ps")
            .args(["-o", "ppid=", "-p", &writer.to_string()])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).trim().parse().unwrap()
    }
}

#[cfg(test)]
mod spec_tests {
    use super::*;
    use std::collections::BTreeSet;

    /// The `"--flag"` literals a source matches on, outside the table and the tests: a flag read by hand.
    fn hand_read_flags(source: &str) -> BTreeSet<String> {
        let source = source
            .split("#[cfg(all(test")
            .next()
            .and_then(|code| code.split("#[cfg(test)]").next())
            .unwrap_or(source);
        let source = match (
            source.find("pub const LOCAL_SPECS"),
            source.find("pub fn help()"),
        ) {
            (Some(start), Some(end)) => format!("{}{}", &source[..start], &source[end..]),
            _ => source.to_owned(),
        };
        let mut found = BTreeSet::new();
        let mut rest = source.as_str();
        while let Some(at) = rest.find("\"--") {
            let tail = &rest[at + 3..];
            let len = tail
                .find(|c: char| !(c.is_ascii_lowercase() || c == '-'))
                .unwrap_or(tail.len());
            if tail[len..].starts_with('"') && len > 0 {
                found.insert(tail[..len].to_owned());
            }
            rest = tail;
        }
        found
    }

    fn words(line: &str) -> Vec<String> {
        line.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn only_the_managed_worktree_install_uses_the_install_queue() {
        let install = |hook, line| {
            let parsed = parse_local("run", &words(line)).unwrap().unwrap();
            worktree_install(&parsed, hook)
        };
        let setup = Some("setup");
        let managed = "--heavy --fresh-admission -- bun run worktree:install";
        assert!(install(setup, managed));
        assert!(install(
            setup,
            "--heavy --fresh-admission -- /bin/bun.exe run worktree:install"
        ));
        assert!(!install(None, managed));
        assert!(!install(Some("pre-merge"), managed));
        for other in [
            "--heavy -- bun run worktree:install",
            "--heavy --all --fresh-admission -- bun run worktree:install",
            "--heavy --fresh-admission -- cargo test",
            "--heavy --fresh-admission -- bun run build",
            "--heavy --fresh-admission -- bun run worktree:install other",
        ] {
            assert!(!install(setup, other), "{other}");
        }
    }

    /// Example values for a form's positionals: each required one, and one optional one if it takes any.
    fn example(form: &LocalForm) -> Vec<String> {
        form.positionals
            .iter()
            .filter(|name| !name.starts_with('[') || form.positionals.len() == 1)
            .map(|name| {
                name.trim_matches(['[', ']'])
                    .split('|')
                    .next()
                    .unwrap()
                    .to_owned()
            })
            .collect()
    }

    fn line(form: &LocalForm) -> Vec<String> {
        let mut line = Vec::new();
        if !form.action.is_empty() {
            line.push(form.action.to_owned());
        }
        line
    }

    #[test]
    fn the_parsers_read_no_flag_the_table_does_not_hold() {
        // Only the detached runners' entry points, which no person types, are matched by hand.
        let hand: BTreeSet<String> = hand_read_flags(include_str!("cli.rs"))
            .into_iter()
            .chain(hand_read_flags(include_str!("keep.rs")))
            .collect();
        assert_eq!(
            hand,
            BTreeSet::from(["runner".to_owned(), "spawn".to_owned()])
        );
    }

    #[test]
    fn each_form_takes_exactly_its_own_flags_and_positionals() {
        for spec in LOCAL_SPECS {
            let every = spec.flags();
            for form in spec.forms {
                let label = format!("{} {}", spec.name, form.action);
                let mut base = line(form);
                for flag in form.flags {
                    base.push(format!("--{flag}"));
                }
                base.extend(example(form));
                let parsed = parse_local(spec.name, &base)
                    .unwrap()
                    .unwrap_or_else(|e| panic!("{label}: {base:?}: {e}"));
                assert_eq!(parsed.form.action, form.action, "{label}");
                for flag in form.flags {
                    assert!(parsed.has(flag), "{label} --{flag}");
                }
                assert_eq!(parsed.positionals, example(form), "{label}");
                // A flag of another form of the same command, or of none, is refused here.
                for flag in every
                    .iter()
                    .filter(|flag| !form.flags.contains(flag))
                    .chain(&["nope"])
                {
                    let mut wrong = line(form);
                    wrong.push(format!("--{flag}"));
                    wrong.extend(example(form));
                    assert!(
                        parse_local(spec.name, &wrong).unwrap().is_err(),
                        "{label} took --{flag}"
                    );
                }
                let required = form
                    .positionals
                    .iter()
                    .filter(|p| !p.starts_with('['))
                    .count();
                if required > 0 {
                    assert!(
                        parse_local(spec.name, &line(form)).unwrap().is_err(),
                        "{label} ran without {:?}",
                        form.positionals
                    );
                }
                if !form.positionals.iter().any(|p| p.ends_with("...]")) {
                    let mut extra = line(form);
                    extra.extend(example(form));
                    extra.extend(words("one two three"));
                    assert!(parse_local(spec.name, &extra).unwrap().is_err(), "{label}");
                }
            }
        }
    }

    #[test]
    fn a_command_tail_keeps_its_own_flags_and_choices_are_checked() {
        let parsed = parse_local("check", &words("--light -- cargo test --release"))
            .unwrap()
            .unwrap();
        assert!(parsed.has("light") && !parsed.has("release"));
        assert_eq!(parsed.positionals, words("cargo test --release"));
        let parsed = parse_local("run", &words("--heavy npm --all"))
            .unwrap()
            .unwrap();
        assert!(parsed.has("heavy") && !parsed.has("all"));
        assert_eq!(parsed.positionals, words("npm --all"));
        assert!(
            parse_local("heavy", &words("limit sometimes"))
                .unwrap()
                .is_err()
        );
        assert!(parse_local("heavy", &words("limit auto")).unwrap().is_ok());
        assert!(
            parse_local("checks", &words("wait --json"))
                .unwrap()
                .is_err()
        );
        assert!(
            parse_local("checks", &words("frobnicate"))
                .unwrap()
                .is_err()
        );
    }

    #[test]
    fn only_a_form_with_its_own_json_flag_answers_as_json() {
        assert!(wants_json("check", &words("status --json --typo")));
        assert!(wants_json("heavy", &words("status --typo --json")));
        // `check CMD --json`: the flag is the command's, passed on as is.
        assert!(!wants_json("check", &words("my-cmd --json")));
        assert!(!wants_json("check", &words("-- my-cmd --json")));
        let parsed = parse_local("check", &words("my-cmd --json"))
            .unwrap()
            .unwrap();
        assert_eq!(parsed.positionals, words("my-cmd --json"));
        assert!(!wants_json("keep", &words("start --json")));
        assert!(!wants_json("check", &words("status")));
    }

    #[test]
    fn the_exit_codes_are_the_ones_the_commands_return() {
        let code = |name: &str, code: i32| {
            let spec = LOCAL_SPECS.iter().find(|spec| spec.name == name).unwrap();
            spec.exit_codes.iter().any(|(c, _)| *c == code.to_string())
        };
        for spec in LOCAL_SPECS {
            assert!(code(spec.name, 0) || spec.name == "run", "{}", spec.name);
            assert!(code(spec.name, EXIT_USAGE), "{}", spec.name);
            assert!(code(spec.name, EXIT_FAILED), "{}", spec.name);
        }
        assert!(code("checks", crate::board::EXIT_UNKNOWN));
        assert!(code("check", crate::board::EXIT_UNKNOWN));
        assert!(code("check", 130));
        assert!(code("run", EXIT_NOT_STARTED));
    }

    #[test]
    fn dispatch_and_help_cover_the_table() {
        let help = help();
        for spec in LOCAL_SPECS {
            assert!(
                help.contains(&format!("\n  {:<10}`", spec.name))
                    || help.starts_with(&format!("  {:<10}`", spec.name)),
                "{}",
                spec.name
            );
            assert!(spec.usage.starts_with(spec.name), "{}", spec.name);
            for action in spec.actions() {
                assert!(
                    spec.usage.contains(&format!("{} {action}", spec.name)),
                    "{} {action}",
                    spec.name
                );
            }
            for flag in spec.flags() {
                assert!(
                    spec.usage.contains(&format!("--{flag}")),
                    "{} --{flag}",
                    spec.name
                );
            }
        }
        let dispatcher = include_str!("cli.rs");
        let dispatcher = &dispatcher[dispatcher.find("pub fn dispatch").unwrap()..];
        let dispatcher = &dispatcher[..dispatcher.find("\n}\n").unwrap()];
        for spec in LOCAL_SPECS {
            assert!(
                dispatcher.contains(&format!("\"{}\" => Some(", spec.name)),
                "{}",
                spec.name
            );
        }
        // A name the table does not hold is not answered locally.
        assert_eq!(dispatch(&["sessions".to_owned()]), None);
    }
}
