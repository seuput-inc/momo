//! Read-only laptop detection. Keep the PowerShell probe and powercfg under the same two 1 MiB pipe bounds.

#[cfg(any(target_os = "macos", windows, test))]
use std::{process::Stdio, time::Duration};
#[cfg(any(target_os = "macos", windows, test))]
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::Command,
};

#[cfg(any(windows, test))]
fn has_battery(report: &str) -> bool {
    // Number.parseInt(stdout.trim(), 10) > 0, even for a decimal prefix past integer range.
    let count = report.trim_start_matches(crate::fs::order::is_js_space);
    let positive = count
        .strip_prefix('+')
        .unwrap_or(count)
        .trim_start_matches('0');
    matches!(positive.as_bytes().first(), Some(b'1'..=b'9'))
}

#[cfg(any(target_os = "macos", test))]
fn mac_has_battery(report: &str) -> bool {
    // A UPS has a different name.
    report.contains("InternalBattery")
}

#[cfg(any(target_os = "macos", windows, test))]
async fn capture(pipe: impl AsyncRead + Unpin, name: &str) -> Result<Vec<u8>, String> {
    const MAX: usize = 1024 * 1024;
    let mut bytes = Vec::new();
    pipe.take(MAX as u64 + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(|e| e.to_string())?;
    if bytes.len() > MAX {
        return Err(format!("{name} maxBuffer length exceeded"));
    }
    Ok(bytes)
}

#[cfg(any(target_os = "macos", windows, test))]
pub(super) async fn output(
    command: &mut Command,
    name: &str,
    timeout: Duration,
) -> Result<String, String> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let mut child = command
        .spawn()
        .map_err(|e| format!("spawn {name} {}", crate::fs::error::uv_code(&e)))?;
    let out = child.stdout.take().expect("piped stdout");
    let err = child.stderr.take().expect("piped stderr");
    let result = tokio::time::timeout(timeout, async {
        tokio::try_join!(capture(out, "stdout"), capture(err, "stderr"), async {
            child.wait().await.map_err(|e| e.to_string())
        })
    })
    .await
    .unwrap_or_else(|_| Err(format!("{name} timed out")));
    match result {
        Ok((stdout, _, status)) if status.success() => {
            Ok(String::from_utf8_lossy(&stdout).into_owned())
        }
        Ok((_, stderr, _)) => Err(format!(
            "Command failed: {name}\n{}",
            String::from_utf8_lossy(&stderr)
        )),
        Err(error) => {
            let _ = child.kill().await;
            Err(error)
        }
    }
}

#[cfg(target_os = "macos")]
pub(super) async fn laptop() -> Result<bool, String> {
    let report = output(
        Command::new("/usr/bin/pmset").args(["-g", "batt"]),
        "/usr/bin/pmset -g batt",
        Duration::from_secs(10),
    )
    .await?;
    Ok(mac_has_battery(&report))
}

#[cfg(windows)]
pub(super) async fn laptop() -> Result<bool, String> {
    let powershell = crate::sys::wsl::system_directory()
        .map_err(|e| e.to_string())?
        .join(r"WindowsPowerShell\v1.0\powershell.exe");
    let args = [
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        "(Get-CimInstance -ClassName Win32_Battery | Measure-Object).Count",
    ];
    let report = output(
        Command::new(&powershell).args(args),
        &format!("{} {}", powershell.display(), args.join(" ")),
        Duration::from_secs(30),
    )
    .await?;
    Ok(has_battery(&report))
}

#[cfg(not(any(target_os = "macos", windows)))]
pub(super) async fn laptop() -> Result<bool, String> {
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mac_is_a_laptop_only_with_its_internal_battery() {
        let laptop = "Now drawing from 'AC Power'\n -InternalBattery-0 (id=4653155)\t100%; charged; 0:00 remaining present: true\n";
        assert!(mac_has_battery(laptop));
        assert!(!mac_has_battery("Now drawing from 'AC Power'\n"));
        assert!(!mac_has_battery(
            "Now drawing from 'AC Power'\n -Back-UPS ES 700 (id=1)\t100%; charging; present: true\n"
        ));
    }

    #[test]
    fn reads_a_positive_decimal_prefix_like_parse_int() {
        for (report, expected) in [
            ("1\r\n", true),
            ("\u{feff} +0002 batteries", true),
            ("99999999999999999999999999999999999999", true),
            ("", false),
            ("0x1", false),
            ("0.2", false),
            ("-2", false),
            ("+ 1", false),
            ("count: 1", false),
        ] {
            assert_eq!(has_battery(report), expected, "{report:?}");
        }
    }

    #[tokio::test]
    async fn refuses_a_positive_count_if_the_command_failed_or_either_pipe_overflowed() {
        #[cfg(unix)]
        let cases = [
            (
                "echo 1; echo failed >&2; exit 1",
                "Command failed: probe\nfailed\n",
            ),
            (
                "echo 1; head -c 1048577 /dev/zero",
                "stdout maxBuffer length exceeded",
            ),
            (
                "echo 1; head -c 1048577 /dev/zero >&2",
                "stderr maxBuffer length exceeded",
            ),
        ];
        #[cfg(windows)]
        let cases = [
            (
                "[Console]::WriteLine('1'); [Console]::Error.Write('failed'); exit 1",
                "Command failed: probe\nfailed",
            ),
            (
                "[Console]::Write('1' * 1048577)",
                "stdout maxBuffer length exceeded",
            ),
            (
                "[Console]::WriteLine('1'); [Console]::Error.Write('1' * 1048577)",
                "stderr maxBuffer length exceeded",
            ),
        ];
        for (script, expected) in cases {
            #[cfg(unix)]
            let mut command = {
                let mut command = Command::new("/bin/sh");
                command.args(["-c", script]);
                command
            };
            #[cfg(windows)]
            let mut command = {
                let shell = crate::sys::wsl::system_directory()
                    .unwrap()
                    .join(r"WindowsPowerShell\v1.0\powershell.exe");
                let mut command = Command::new(shell);
                command.args(["-NoProfile", "-NonInteractive", "-Command", script]);
                command
            };
            assert_eq!(
                output(&mut command, "probe", Duration::from_secs(30))
                    .await
                    .unwrap_err(),
                expected
            );
        }
    }
}
