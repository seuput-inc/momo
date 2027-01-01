//! Ending what sessions left running, by the person's hand (after Orca's resource manager kill and "Kill all sessions",
//! `components/status-bar/resources/popover/resource-usage-kill-dialog.tsx` and `runtime/terminal/stop/
//! project-terminal-stop.ts` at d75eb51c, MIT; narrowed to Momo's session tags).
//!
//! `endSession` ends the processes of one tag: all of them when no live session holds the tag (a closed
//! session's leftovers), or, only when the person picked a live session (`picked`), what it started, never its omp
//! (nor the launcher's runtime and console host on Windows), whose end is closing the tab. `endAll` ends every
//! tag no live session holds. Both go through `procs.end` (asked first, killed after the grace), so the app's own
//! processes (a tag it runs under is refused as `own`), untagged processes and another user's (whose environment
//! cannot be read, so they carry no tag) are never targets.

use std::collections::HashSet;

use serde::Deserialize;

use super::{EndParams, Pinned, Report, Row, SESSION_TAG_ENV, check_env, check_tag, end, scan};
use crate::server::{Fault, Scope};

pub(super) const GRACE_MS: u64 = 5_000;
pub(super) const TIMEOUT_MS: u64 = 20_000;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SessionParams {
    #[serde(default)]
    env: Option<String>,
    tag: String,
    /// Every tag a live session holds now (main's `SessionProcesses`).
    live: Vec<String>,
    /// The person picked this live session: end what it started, keep its omp.
    #[serde(default)]
    picked: bool,
    /// The session's omp (its launcher on Windows), kept when a live session is picked.
    #[serde(default)]
    omp_pid: Option<u32>,
    #[serde(default)]
    grace_ms: Option<u64>,
    #[serde(default)]
    timeout_ms: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AllParams {
    #[serde(default)]
    env: Option<String>,
    live: Vec<String>,
    #[serde(default)]
    grace_ms: Option<u64>,
    #[serde(default)]
    timeout_ms: Option<u64>,
    /// The tags this app's own `session-processes.json` wrote (live or released): End all never ends another's.
    #[serde(default)]
    owned: Vec<String>,
}

/// The caller's selected tag has already been checked against the profile's ownership ledger.
pub(super) struct Owners {
    pub live: Vec<String>,
    pub owned: Vec<String>,
    pub omp_pid: Option<u32>,
}

pub(super) async fn end_confirmed(
    owners: Owners,
    selected: Option<(String, bool)>,
    scope: Scope,
) -> Result<Report, Fault> {
    if let Some((tag, picked)) = selected {
        end_session(
            SessionParams {
                env: None,
                live: owners.live,
                tag,
                picked,
                omp_pid: owners.omp_pid,
                grace_ms: None,
                timeout_ms: None,
            },
            scope,
        )
        .await
    } else {
        end_all(
            AllParams {
                env: None,
                live: owners.live,
                owned: owners.owned,
                grace_ms: None,
                timeout_ms: None,
            },
            scope,
        )
        .await
    }
}

/// The processes of a picked live session to end: every one carrying its tag but its omp, the omp's runtime under a
/// Windows launcher, and console hosts, each by its id and start.
fn picked_targets(rows: &[Row], tag: &str, omp_pid: Option<u32>, windows: bool) -> Vec<Pinned> {
    let runtime =
        omp_pid.and_then(|pid| super::accounting::windows_launcher_runtime_pid(rows, pid, windows));
    rows.iter()
        .filter(|row| row.tag.as_deref() == Some(tag))
        .filter(|row| Some(row.pid) != omp_pid && Some(row.pid) != runtime)
        .filter(|row| !(windows && row.name.eq_ignore_ascii_case("conhost.exe")))
        .filter_map(|row| {
            row.started_ms.map(|started_ms| Pinned {
                pid: row.pid,
                started_ms,
            })
        })
        .collect()
}

async fn end_session(params: SessionParams, scope: Scope) -> Result<Report, Fault> {
    let env = params.env.unwrap_or_else(|| SESSION_TAG_ENV.to_owned());
    check_env(&env)?;
    check_tag(&params.tag)?;
    for tag in &params.live {
        check_tag(tag)?;
    }
    let live = params.live.contains(&params.tag);
    if live && !params.picked {
        return Err(Fault::new(
            "live_session",
            "A live session holds these processes: pick that session to end what it started",
        ));
    }
    let only = if live {
        let rows = scan(
            &env,
            params.timeout_ms.unwrap_or(TIMEOUT_MS),
            scope.clone(),
            HashSet::from([params.tag.clone()]),
            true,
        )
        .await?;
        let targets = picked_targets(&rows, &params.tag, params.omp_pid, cfg!(windows));
        if targets.is_empty() {
            return Ok(Report::default());
        }
        Some(targets)
    } else {
        None
    };
    end(
        EndParams {
            env,
            tags: vec![params.tag],
            keep_arg: None,
            only,
            grace_ms: params.grace_ms.unwrap_or(GRACE_MS),
            timeout_ms: params.timeout_ms.unwrap_or(TIMEOUT_MS),
        },
        scope,
    )
    .await
}

async fn end_all(params: AllParams, scope: Scope) -> Result<Report, Fault> {
    let env = params.env.unwrap_or_else(|| SESSION_TAG_ENV.to_owned());
    check_env(&env)?;
    for tag in &params.live {
        check_tag(tag)?;
    }
    let timeout_ms = params.timeout_ms.unwrap_or(TIMEOUT_MS);
    let rows = scan(&env, timeout_ms, scope.clone(), HashSet::new(), false).await?;
    let live: HashSet<&str> = params.live.iter().map(String::as_str).collect();
    // Only the tags this app wrote: another Momo (another profile) running under the same account keeps its own.
    let owned: HashSet<&str> = params.owned.iter().map(String::as_str).collect();
    let mut tags: Vec<String> = rows
        .iter()
        .filter_map(|row| row.tag.clone())
        .filter(|tag| {
            owned.contains(tag.as_str()) && !live.contains(tag.as_str()) && check_tag(tag).is_ok()
        })
        .collect();
    tags.sort();
    tags.dedup();
    if tags.is_empty() {
        return Ok(Report::default());
    }
    end(
        EndParams {
            env,
            tags,
            keep_arg: None,
            only: None,
            grace_ms: params.grace_ms.unwrap_or(GRACE_MS),
            timeout_ms,
        },
        scope,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufRead;
    use std::process::{Child, Command, Stdio};

    // One variable per test: `endAll` ends every tag no live session holds, so tests running at once must not see
    // each other's tags.
    const ENV_ALL: &str = "MOMO_TEST_LEFTOVERS_ALL";
    const ENV_CLOSED: &str = "MOMO_TEST_LEFTOVERS_CLOSED";
    const LIVE: &str = "11111111111111111111111111111111";
    const CLOSED: &str = "22222222222222222222222222222222";
    /// A tag another Momo (another profile) wrote: not this app's to end.
    const FOREIGN: &str = "33333333333333333333333333333333";
    /// Set for the stand-in of a session's omp (`a_sessions_omp`).
    const STAND_IN: &str = "MOMO_TEST_LEFTOVERS_STAND_IN";

    /// The pid a stand-in names (`program <pid>`). Run one test at a time (`RUST_TEST_THREADS=1`), libtest writes
    /// `test <name> ... ` before the test body runs, so the name may follow it on the same line.
    fn named_program(out: impl std::io::Read) -> Option<u32> {
        std::io::BufReader::new(out)
            .lines()
            .map_while(Result::ok)
            .find_map(|line| line.split_once("program ")?.1.trim().parse().ok())
    }

    /// A session as Momo starts one: its omp (here this test binary, tagged, leading a process group of its own as
    /// `sys::own_group` starts a tab's omp) and a long system program the omp started (`sleep`, `ping` on Windows),
    /// which inherits the tag. On macOS 27 the kernel hides the environment of Apple's own programs (`/bin/sleep`),
    /// so that program's tag is known only from the omp that started it.
    struct Session {
        omp: Child,
        program: u32,
    }

    impl Session {
        fn start(env: &str, tag: &str) -> Session {
            let mut command = Command::new(std::env::current_exe().unwrap());
            command
                .args([
                    "procs::leftovers::tests::a_sessions_omp",
                    "--exact",
                    "--ignored",
                    "--nocapture",
                ])
                .env_remove(SESSION_TAG_ENV)
                .env(env, tag)
                .env(STAND_IN, "1")
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            #[cfg(unix)]
            {
                use std::os::unix::process::CommandExt;
                command.process_group(0);
            }
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                command.creation_flags(0x0800_0000);
            }
            let mut omp = command.spawn().unwrap();
            let program = named_program(omp.stdout.take().unwrap())
                .expect("the stand-in names the program it started");
            Session { omp, program }
        }

        fn omp(&self) -> u32 {
            self.omp.id()
        }

        /// The omp ends as a closed tab's does; what it started stays, left to the system.
        fn close(&mut self) {
            let _ = self.omp.kill();
            let _ = self.omp.wait();
        }
    }

    impl Drop for Session {
        fn drop(&mut self) {
            let _ = self.omp.kill();
            let _ = self.omp.wait();
            #[cfg(unix)]
            crate::sys::signal(self.program, true);
            #[cfg(windows)]
            let _ = Command::new("taskkill")
                .args(["/F", "/PID", &self.program.to_string()])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }

    #[test]
    #[ignore = "the omp of a session the leftovers tests start: it starts a long program and waits for it"]
    fn a_sessions_omp() {
        if std::env::var_os(STAND_IN).is_none() {
            return;
        }
        let mut command = if cfg!(windows) {
            let mut command = Command::new("ping");
            command.args(["-n", "120", "127.0.0.1"]);
            command
        } else {
            let mut command = Command::new("sleep");
            command.arg("120");
            command
        };
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000);
        }
        let mut program = command.spawn().unwrap();
        println!("program {}", program.id());
        let _ = std::io::Write::flush(&mut std::io::stdout());
        let _ = program.wait();
    }

    /// Set for the stand-ins of `end_all_ends_a_detached_system_program_whose_starter_and_leader_are_gone`.
    #[cfg(target_os = "macos")]
    const DETACHING: &str = "MOMO_TEST_LEFTOVERS_DETACHING";

    /// A session's leader (`DETACHING=leader`): once told to go on, it starts a short child and exits after it.
    /// The child (`DETACHING=child`) starts `/bin/sleep` in a process group of its own, as node's
    /// `spawn('/bin/sleep', ['45'], {detached: true}).unref()` does, names it and exits at once.
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "a stand-in the detached-program test starts"]
    fn a_detaching_session() {
        let Some(role) = std::env::var_os(DETACHING) else {
            return;
        };
        if role == "leader" {
            let mut go = String::new();
            let _ = std::io::stdin().read_line(&mut go);
            let status = Command::new(std::env::current_exe().unwrap())
                .args([
                    "procs::leftovers::tests::a_detaching_session",
                    "--exact",
                    "--ignored",
                    "--nocapture",
                ])
                .env(DETACHING, "child")
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .status();
            assert!(status.is_ok());
            return;
        }
        let mut command = Command::new("/bin/sleep");
        command
            .arg("45")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        // Never waited for: it outlives this child, as a detached program does; the test ends it.
        #[allow(clippy::zombie_processes)]
        let program = command.spawn().unwrap();
        println!("program {}", program.id());
        let _ = std::io::Write::flush(&mut std::io::stdout());
    }

    /// Delta review blocker 7: a session's short child started `/bin/sleep` detached (a session and group of its own),
    /// then the child and the session's leader ended before any scan: the sleep's parent is the system, its group is
    /// no session's, and macOS hides its environment. It is still the session's, learned when it was started, and End
    /// all ends it by its id and start.
    #[cfg(target_os = "macos")]
    #[test]
    fn end_all_ends_a_detached_system_program_whose_starter_and_leader_are_gone() {
        use super::super::tests::run_core_fixture;
        run_core_fixture(
            "procs::leftovers::tests::ending_a_detached_system_program",
            &[],
        );
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    #[ignore = "run in a fresh core by the detached system program test"]
    async fn ending_a_detached_system_program() {
        const ENV_DETACHED: &str = "MOMO_TEST_LEFTOVERS_DETACHED";
        let tag = super::super::tests::new_tag();
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "procs::leftovers::tests::a_detaching_session",
                "--exact",
                "--ignored",
                "--nocapture",
            ])
            .env(ENV_DETACHED, &tag)
            .env(DETACHING, "leader")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        let mut leader = command.spawn().unwrap();
        // One scan sees the tagged leader, as the core's scans of a live session do.
        wait_tagged(ENV_DETACHED, &[(leader.id(), &tag)]).await;
        std::io::Write::write_all(leader.stdin.as_mut().unwrap(), b"go\n").unwrap();
        let program = named_program(leader.stdout.take().unwrap())
            .expect("the child names the program it started");
        let _ = leader.wait();
        struct Reap(u32);
        impl Drop for Reap {
            fn drop(&mut self) {
                crate::sys::signal(self.0, true);
            }
        }
        let _reap = Reap(program);
        let report = end_all(
            AllParams {
                env: Some(ENV_DETACHED.into()),
                live: vec![],
                owned: vec![tag],
                grace_ms: Some(500),
                timeout_ms: Some(10_000),
            },
            Scope::detached(),
        )
        .await
        .unwrap();
        assert!(ended(&report, program), "{report:?}");
    }

    fn alive(child: &mut Child) -> bool {
        matches!(child.try_wait(), Ok(None))
    }

    /// Scans until each `(pid, tag)` reads with its tag.
    async fn wait_tagged(env: &str, wanted: &[(u32, &str)]) {
        for _ in 0..100 {
            let rows = scan(env, 10_000, Scope::detached(), HashSet::new(), false)
                .await
                .unwrap();
            if wanted.iter().all(|(pid, tag)| {
                rows.iter()
                    .any(|row| row.pid == *pid && row.tag.as_deref() == Some(*tag))
            }) {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        panic!("the tagged processes never showed: {wanted:?}");
    }

    fn ended(report: &Report, pid: u32) -> bool {
        report.ended.iter().any(|ended| ended.pid == pid)
    }

    #[tokio::test]
    async fn accounts_and_ends_only_owned_v078_survivors() {
        use super::super::{LEGACY_SESSION_TAG_ENV, accounting, tests::new_tag};

        let tag = new_tag();
        let mut legacy = Session::start(LEGACY_SESSION_TAG_ENV, &tag);
        let mut foreign = Session::start(LEGACY_SESSION_TAG_ENV, &new_tag());
        let rows = scan(
            SESSION_TAG_ENV,
            10_000,
            Scope::detached(),
            HashSet::new(),
            false,
        )
        .await
        .unwrap();
        let usage = accounting::aggregate(
            &rows,
            &[],
            &[],
            std::process::id(),
            None,
            cfg!(windows),
            true,
            None,
            // This real scan has no session metadata. Include every group so
            // other running chats cannot push the fixture out of the top 16.
            usize::MAX,
            0,
        );
        let group = usage.orphans.iter().find(|g| g.tag == tag).unwrap();
        assert!(group.total_bytes > 0);
        assert!(group.top_processes.iter().any(|p| p.pid == legacy.omp()));

        let report = end_all(
            AllParams {
                env: None,
                live: vec![],
                owned: vec![tag],
                grace_ms: Some(500),
                timeout_ms: Some(10_000),
            },
            Scope::detached(),
        )
        .await
        .unwrap();
        assert!(ended(&report, legacy.omp()));
        legacy.omp.wait().unwrap();
        assert!(alive(&mut foreign.omp));
    }

    #[tokio::test]
    async fn end_all_ends_only_what_no_live_session_holds() {
        let mut live = Session::start(ENV_ALL, LIVE);
        let mut closed = Session::start(ENV_ALL, CLOSED);
        let mut foreign = Session::start(ENV_ALL, FOREIGN);
        wait_tagged(
            ENV_ALL,
            &[
                (live.program, LIVE),
                (closed.omp(), CLOSED),
                (closed.program, CLOSED),
                (foreign.program, FOREIGN),
            ],
        )
        .await;
        let report = end_all(
            AllParams {
                env: Some(ENV_ALL.into()),
                live: vec![LIVE.into()],
                owned: vec![LIVE.into(), CLOSED.into()],
                grace_ms: Some(500),
                timeout_ms: Some(10_000),
            },
            Scope::detached(),
        )
        .await
        .unwrap();
        assert!(ended(&report, closed.omp()), "{report:?}");
        // Re-review B12: the system program the closed session's omp started goes with it.
        assert!(ended(&report, closed.program), "{report:?}");
        assert!(
            !ended(&report, live.omp()) && !ended(&report, live.program),
            "{report:?}"
        );
        let _ = closed.omp.wait();
        assert!(alive(&mut live.omp), "a live session's process was touched");
        // Review row 21: another profile's process under the same account stays.
        assert!(
            alive(&mut foreign.omp) && !ended(&report, foreign.program),
            "another app's process was touched"
        );
    }

    /// A picked session's processes are ended by their id and start (`procs.end` `only`), which Linux reads from `ps`'s
    /// elapsed seconds, a different number on every scan; Linux runs tests and CI only, as for
    /// `procs::tests::ends_only_the_processes_pinned_by_their_start`. On Windows a tab's omp is a launcher whose one
    /// child is the runtime, kept with it (`windows_launcher_runtime_pid`), so there the omp and what the session
    /// started are two tagged processes of their own, which Windows reads the environment of.
    #[cfg(windows)]
    #[tokio::test]
    async fn end_session_refuses_a_live_session_unless_picked_and_then_keeps_its_omp() {
        const ENV_PICKED: &str = "MOMO_TEST_LEFTOVERS_PICKED";
        const ENV_TAG: &str = "33333333333333333333333333333333";
        let long = || {
            let mut command = Command::new("ping");
            command
                .args(["-n", "120", "127.0.0.1"])
                .env(ENV_PICKED, ENV_TAG)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000);
            command.spawn().unwrap()
        };
        let mut omp = long();
        let mut child = long();
        wait_tagged(ENV_PICKED, &[(omp.id(), ENV_TAG), (child.id(), ENV_TAG)]).await;
        let omp_pid = omp.id();
        let ask = |picked| SessionParams {
            env: Some(ENV_PICKED.into()),
            tag: ENV_TAG.into(),
            live: vec![ENV_TAG.into()],
            picked,
            omp_pid: Some(omp_pid),
            grace_ms: Some(500),
            timeout_ms: Some(10_000),
        };
        let refused = end_session(ask(false), Scope::detached())
            .await
            .unwrap_err();
        assert_eq!(refused.code, "live_session");
        assert!(alive(&mut omp) && alive(&mut child));
        let report = end_session(ask(true), Scope::detached()).await.unwrap();
        assert!(ended(&report, child.id()), "{report:?}");
        let _ = child.wait();
        assert!(alive(&mut omp), "the picked session's omp was ended");
        let _ = omp.kill();
        let _ = omp.wait();
    }

    /// The same on macOS, with the session as Momo starts it: its omp and a system program it started, whose
    /// environment macOS 27 hides (re-review B12).
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn end_session_refuses_a_live_session_unless_picked_and_then_keeps_its_omp() {
        const ENV_PICKED: &str = "MOMO_TEST_LEFTOVERS_PICKED";
        const ENV_TAG: &str = "33333333333333333333333333333333";
        let mut session = Session::start(ENV_PICKED, ENV_TAG);
        wait_tagged(
            ENV_PICKED,
            &[(session.omp(), ENV_TAG), (session.program, ENV_TAG)],
        )
        .await;
        let omp_pid = session.omp();
        let ask = |picked| SessionParams {
            env: Some(ENV_PICKED.into()),
            tag: ENV_TAG.into(),
            live: vec![ENV_TAG.into()],
            picked,
            omp_pid: Some(omp_pid),
            grace_ms: Some(500),
            timeout_ms: Some(10_000),
        };
        let refused = end_session(ask(false), Scope::detached())
            .await
            .unwrap_err();
        assert_eq!(refused.code, "live_session");
        assert!(alive(&mut session.omp));
        let report = end_session(ask(true), Scope::detached()).await.unwrap();
        assert!(ended(&report, session.program), "{report:?}");
        // The stand-in waits for its program: it returns once that ended.
        let _ = session.omp.wait();
        assert!(
            !ended(&report, omp_pid),
            "the picked session's omp was ended"
        );
    }

    #[tokio::test]
    async fn end_session_of_a_closed_session_ends_all_of_it() {
        const GONE: &str = "44444444444444444444444444444444";
        let mut first = Session::start(ENV_CLOSED, GONE);
        let mut second = Session::start(ENV_CLOSED, GONE);
        wait_tagged(ENV_CLOSED, &[(first.program, GONE), (second.program, GONE)]).await;
        // Re-review B12: the session closed; its omps are gone and what they started now belongs to the system.
        first.close();
        second.close();
        let report = end_session(
            SessionParams {
                env: Some(ENV_CLOSED.into()),
                tag: GONE.into(),
                live: vec![LIVE.into()],
                picked: false,
                omp_pid: None,
                grace_ms: Some(500),
                timeout_ms: Some(10_000),
            },
            Scope::detached(),
        )
        .await
        .unwrap();
        // Both, and on Windows the console host each one's hidden console has, which carries the tag too.
        for pid in [first.program, second.program] {
            assert!(ended(&report, pid), "{report:?}");
        }
    }
}
