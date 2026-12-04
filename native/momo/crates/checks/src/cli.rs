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
//! - `momo checks wait [ID]`, `checks status`: see `board.rs`.

use std::io::{self, BufRead, Write};

use crate::heavy::{self, HELD_ENV, Owner, Pool, Waiting};
use crate::sys::child_command;

pub const EXIT_FAILED: i32 = 1;
pub const EXIT_USAGE: i32 = 2;
/// A command that could not start, as a shell reports it.
pub const EXIT_NOT_STARTED: i32 = 127;

/// One local command as `momo help` and `momo agent-context` describe it. The parsers below are hand-written; the
/// test `the_table_names_every_flag_the_parsers_read` keeps this table and them in step.
pub struct LocalSpec {
    pub name: &'static str,
    pub usage: &'static str,
    pub summary: &'static str,
    /// Its first word's choices (`heavy limit|status|hold`); empty when it takes a command or nothing.
    pub actions: &'static [&'static str],
    /// `(flag, type)`: type `boolean` (all of them today).
    pub flags: &'static [(&'static str, &'static str)],
    /// The `momo help` lines, after the name.
    pub help: &'static str,
}

pub const LOCAL_SPECS: &[LocalSpec] = &[
    LocalSpec {
        name: "run",
        usage: "run --heavy [--all] [--fresh-admission] [--] CMD [ARG...]",
        summary: "Run CMD under this computer's heavy limit; exits with CMD's code.",
        actions: &[],
        flags: &[("heavy", "boolean"), ("all", "boolean"), ("fresh-admission", "boolean")],
        help: concat!(
            "`run --heavy [--all] [--] CMD [ARG...]`: run CMD under this computer's heavy limit (all slots with --all).
",
            "            Add --fresh-admission for a separate operation that must take its own lease.
",
            "            To reserve expected writes, set MOMO_WRITE_BYTES to a JSON object mapping absolute output paths to incremental bytes.
",
        ),
    },
    LocalSpec {
        name: "heavy",
        usage: "heavy limit off|auto | heavy status [--json] | heavy hold [--all]",
        summary: "This computer's heavy-work admission: limit, status, hold.",
        actions: &["limit", "status", "hold"],
        flags: &[("json", "boolean"), ("all", "boolean")],
        help: concat!(
            "`heavy limit off|auto` disables or restores this computer's slot and free-space checks before work starts.
",
            "            `heavy status [--json]` shows the limit, slots and queue. `heavy hold [--all]` holds slots until stdin closes
",
            "            or prints `unlimited` if no slot is required.
",
        ),
    },
    LocalSpec {
        name: "check",
        usage: "check [--full] [--light] [--release] [--] CMD [ARG...] | check status [ID] [--all] [--json] | check attach [ID] | check cancel ID",
        summary: "Run a test suite or check, reusing only results whose inputs are unchanged.",
        actions: &["status", "attach", "cancel"],
        flags: &[
            ("full", "boolean"),
            ("light", "boolean"),
            ("release", "boolean"),
            ("all", "boolean"),
            ("json", "boolean"),
        ],
        help: concat!(
            "`check [--full] [--light] [--release] [--] CMD [ARG...]`: run a test suite or check, reusing only results
",
            "            whose inputs are unchanged; survives Momo restarts. `check status [ID] [--all] [--json]`,
",
            "            `check attach [ID]`, `check cancel ID`.
",
        ),
    },
    LocalSpec {
        name: "keep",
        usage: "keep start DIR | keep cancel DIR",
        summary: "Run the command DIR/spec.json names so it outlives the caller and Momo.",
        actions: &["start", "cancel"],
        flags: &[],
        help: concat!(
            "`keep start DIR` runs the command DIR/spec.json names so it outlives the caller and Momo (output in
",
            "            DIR/output.log, exit code in DIR/exit); `keep cancel DIR` ends it.
",
        ),
    },
    LocalSpec {
        name: "checks",
        usage: "checks wait [ID] | checks status",
        summary: "A check run's judgment as JSON (wait), or this computer's pool and runs (status).",
        actions: &["wait", "status"],
        flags: &[],
        help: concat!(
            "`checks wait [ID]` blocks until a check run ends, then prints its judgment as JSON: verdict, each failed
",
            "            test with its first error, known flaky or not, what to do next (exit 0 green, 1 red, 4 unknown).
",
            "            `checks status` prints this computer's heavy pool and check runs, with who started each, as JSON.
",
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

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

/// Runs a local command; `None` when `argv` names none, so the caller goes on with the control commands.
pub fn dispatch(argv: &[String]) -> Option<i32> {
    let (name, rest) = argv.split_first()?;
    match name.as_str() {
        "run" => Some(run(rest)),
        "heavy" => Some(heavy_command(rest)),
        "check" => Some(check_command(rest)),
        "keep" => Some(crate::keep::command(rest)),
        "checks" => Some(checks_command(rest)),
        _ => None,
    }
}

fn checks_command(rest: &[String]) -> i32 {
    match rest.split_first().map(|(word, more)| (word.as_str(), more)) {
        Some(("status", [])) => match pool(&[]) {
            Ok(pool) => crate::board::status(&pool),
            Err(e) => {
                eprintln!("momo: {e}");
                EXIT_FAILED
            }
        },
        Some(("wait", [])) => crate::board::wait(None),
        Some(("wait", [id])) if !id.starts_with('-') => crate::board::wait(Some(id)),
        _ => usage("checks takes `wait [ID]` or `status`"),
    }
}

fn check_command(rest: &[String]) -> i32 {
    let word = |at: usize| rest.get(at).map(String::as_str);
    match word(0) {
        Some("--spawn") => return word(1).map_or(EXIT_USAGE, crate::check::spawn_runner),
        Some("--runner") => return word(1).map_or(EXIT_USAGE, crate::check::run_runner),
        Some("status") => {
            let mut id = None;
            let (mut all, mut json) = (false, false);
            for a in &rest[1..] {
                match a.as_str() {
                    "--all" => all = true,
                    "--json" => json = true,
                    flag if flag.starts_with('-') => {
                        return usage(&format!("check status: unknown option {flag}"));
                    }
                    other => id = Some(other),
                }
            }
            return crate::check::status(id, all, json);
        }
        Some("attach") => return crate::check::attach(word(1)),
        Some("cancel") => {
            return match word(1) {
                Some(id) => crate::check::cancel(id),
                None => usage("check cancel needs a run id (momo check status lists them)"),
            };
        }
        _ => {}
    }
    let (mut full, mut light, mut release) = (false, false, false);
    let mut at = 0;
    while at < rest.len() {
        match rest[at].as_str() {
            "--full" => full = true,
            "--light" => light = true,
            "--release" => release = true,
            "--" => {
                at += 1;
                break;
            }
            flag if flag.starts_with('-') => {
                return usage(&format!("check: unknown option {flag}"));
            }
            _ => break,
        }
        at += 1;
    }
    if at >= rest.len() {
        return usage(
            "check needs a command: momo check [--full] [--light] [--release] [--] CMD [ARG...]",
        );
    }
    crate::check::start(crate::check::Start {
        argv: rest[at..].to_vec(),
        full,
        light,
        release,
    })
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

fn usage(message: &str) -> i32 {
    eprintln!("momo: {message}\nRun `momo help` for the commands.");
    EXIT_USAGE
}

/// The pool, judging the disk by the volumes `command` writes to (none: this folder and the temp folder).
fn pool(command: &[String]) -> io::Result<Pool> {
    let mut pool = Pool::machine(&env)?;
    let here = std::env::current_dir().unwrap_or_else(|_| std::env::temp_dir());
    pool.volumes = if command.is_empty() {
        heavy::Volumes::of_hold(&here, &env)?
    } else {
        heavy::Volumes::of_work(&here, command, &env)
    };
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

fn wait_line(w: &Waiting, size: usize, weight: usize) -> String {
    if let Some(reason) = w.pressure
        && w.ahead == 0
        && size.saturating_sub(w.holders.len()) >= weight
    {
        return format!(
            "momo: waiting before starting heavy work: {}\n",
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
            "momo: waiting for disk space before starting heavy work: {}; work already running goes on\n",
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
        "momo: waiting for a heavy slot; {} ahead in the queue{sep}{pressure}; held by {}\n",
        w.ahead,
        if holders.is_empty() {
            "nobody yet".into()
        } else {
            holders.join(", ")
        }
    )
}

/// Takes slots for `command` (`label` names it in status), printing the wait line when it has to wait.
fn take(weight: usize, command: &[String], label: &str) -> io::Result<heavy::Lease> {
    let pool = pool(command)?;
    let weight = if weight == 0 { pool.size } else { weight };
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
        |w| eprint!("{}", wait_line(w, pool.size, weight)),
    )?;
    if lease.has_slots() && lease.waited.as_secs() >= 1 {
        eprintln!(
            "momo: heavy slot taken after {}",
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

fn run(rest: &[String]) -> i32 {
    let mut heavy = false;
    let mut fresh = false;
    let mut all = false;
    let mut at = 0;
    while at < rest.len() {
        match rest[at].as_str() {
            "--heavy" => heavy = true,
            "--fresh-admission" => fresh = true,
            "--all" => all = true,
            "--" => {
                at += 1;
                break;
            }
            flag if flag.starts_with('-') => return usage(&format!("run: unknown option {flag}")),
            _ => break,
        }
        at += 1;
    }
    let command = &rest[at..];
    if !heavy {
        return usage("run needs --heavy (run --heavy [--all] [--] CMD [ARG...])");
    }
    if command.is_empty() {
        return usage("run --heavy needs a command");
    }
    let line = command.join(" ");
    // A managed install starts after checkout admission ended; never reuse the invoking session's lease.
    let lease = if !fresh && held_by_ancestor() {
        None
    } else {
        match take(if all { 0 } else { 1 }, command, &line) {
            Ok(lease) => Some(lease),
            Err(e) => {
                eprintln!("momo: cannot take a heavy slot: {e}");
                return EXIT_FAILED;
            }
        }
    };
    let code = run_holding(command, lease.as_ref());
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
fn run_holding(command: &[String], lease: Option<&heavy::Lease>) -> i32 {
    use std::io::IsTerminal;
    use std::process::Stdio;
    let mut child = child_command(&command[0]);
    child.args(&command[1..]);
    if let Some(lease) = lease {
        if lease.has_slots() {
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
            }
        }
    });
    let here = std::env::current_dir().unwrap_or_else(|_| std::env::temp_dir());
    let watch = crate::watch::Watch::start(
        heavy::Volumes::of_work(&here, command, &env),
        None,
        |line| eprintln!("momo: {line}"),
        Some(Box::new(move || stop_process(pid, crate::watch::GRACE))),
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

fn heavy_command(rest: &[String]) -> i32 {
    match rest.first().map(String::as_str) {
        Some("limit") => {
            let limited = match &rest[1..] {
                [mode] if mode == "off" => false,
                [mode] if mode == "auto" => true,
                _ => return usage("heavy limit takes off or auto"),
            };
            match pool(&[]).and_then(|pool| pool.set_admission_limited(limited)) {
                Ok(()) => 0,
                Err(e) => {
                    eprintln!("momo: cannot set the heavy limit: {e}");
                    EXIT_FAILED
                }
            }
        }
        Some("status") => {
            let json = match &rest[1..] {
                [] => false,
                [flag] if flag == "--json" => true,
                _ => return usage("heavy status takes only --json"),
            };
            let pool = match pool(&[]) {
                Ok(p) => p,
                Err(e) => {
                    eprintln!("momo: {e}");
                    return EXIT_FAILED;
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
        Some("hold") => {
            let all = match &rest[1..] {
                [] => false,
                [flag] if flag == "--all" => true,
                _ => return usage("heavy hold takes only --all"),
            };
            // Inside a command that already holds (`run --heavy`, another hold whose pid the holder exported), the
            // outer lease covers it: taking another slot would wait on itself where the pool has one.
            let lease = if held_by_ancestor() {
                None
            } else {
                let label = env("MOMO_HEAVY_LABEL").unwrap_or_else(|| "heavy hold".into());
                match take(if all { 0 } else { 1 }, &[], &label) {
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
        _ => usage("heavy takes status, hold or limit off|auto"),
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
        let full = wait_line(&waiting, 1, 1);
        assert!(full.starts_with("momo: waiting for a heavy slot;"));
        assert!(full.contains("high host load; held by builder"));
        assert_eq!(
            wait_line(&waiting, 2, 1),
            "momo: waiting before starting heavy work: high host load\n"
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

    /// The `"--flag"` literals a parser source matches on, outside the table and the tests.
    fn parsed_flags(source: &str) -> BTreeSet<String> {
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
        // The detached runner's own entry points, never typed by a person.
        found.remove("spawn");
        found.remove("runner");
        found
    }

    #[test]
    fn the_table_names_every_flag_the_parsers_read() {
        let read: BTreeSet<String> = parsed_flags(include_str!("cli.rs"))
            .into_iter()
            .chain(parsed_flags(include_str!("keep.rs")))
            .collect();
        let listed: BTreeSet<String> = LOCAL_SPECS
            .iter()
            .flat_map(|spec| spec.flags.iter().map(|(flag, _)| (*flag).to_owned()))
            .collect();
        assert_eq!(listed, read);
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
            for action in spec.actions {
                assert!(
                    spec.usage.contains(&format!("{} {action}", spec.name))
                        || spec.usage.contains(&format!("{action}|"))
                        || spec.usage.contains(&format!("|{action}")),
                    "{} {action}",
                    spec.name
                );
            }
        }
        let dispatcher = include_str!("cli.rs");
        let dispatcher = &dispatcher[dispatcher.find("pub fn dispatch").unwrap()..];
        let dispatcher = &dispatcher[..dispatcher
            .find(
                "
}
",
            )
            .unwrap()];
        let arms = dispatcher.matches("=> Some(").count();
        assert_eq!(arms, LOCAL_SPECS.len());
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
