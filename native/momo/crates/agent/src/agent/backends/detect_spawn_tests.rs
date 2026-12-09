//! The agent's managed children as `sys` starts them (moved from `momo-base`'s `sys` tests with the crate split).

use std::process::Stdio;
use tokio::process::Command;

use crate::sys::process_priority as priority;

#[tokio::test]
async fn managed_shell_inherits_the_callers_cargo_jobs() {
    #[cfg(unix)]
    let mut command = {
        let mut shell = Command::new("sh");
        shell.args(["-c", r#"printf %s "${CARGO_BUILD_JOBS-}""#]);
        crate::sys::own_group(shell.as_std_mut());
        shell
    };
    #[cfg(windows)]
    let mut command = {
        let mut shell = Command::new("powershell.exe");
        shell.args([
            "-NoProfile",
            "-Command",
            "[Console]::Write($env:CARGO_BUILD_JOBS)",
        ]);
        shell
    };
    command.stdout(Stdio::piped());
    let (child, mut tree) = super::spawn_managed_child(&mut command, "test shell").unwrap();
    let output = child.wait_with_output().await.unwrap();
    tree.mark_reaped();
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        std::env::var("CARGO_BUILD_JOBS").unwrap_or_default()
    );
}

#[tokio::test]
async fn a_managed_agent_runs_lowered() {
    #[cfg(unix)]
    let (mut command, expected) = (Command::new("cat"), 10);
    #[cfg(windows)]
    let (mut command, expected) = (Command::new("cmd.exe"), 0x4000);
    #[cfg(windows)]
    command.args(["/d", "/q"]);
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(unix)]
    crate::sys::own_group(command.as_std_mut());
    let (mut agent, mut tree) = super::spawn_managed_child(&mut command, "test agent").unwrap();
    assert_eq!(priority(Some(&agent)), expected);
    tree.terminate_and_wait(&mut agent).await;
}
