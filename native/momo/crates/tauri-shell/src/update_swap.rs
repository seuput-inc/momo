//! Detached helper for an already verified, staged bundle. It outlives the shell and waits for its PID.
use std::io;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};

fn command(profile: &Path, staged: &Path, bundle: &Path, version: &str, relaunch: bool) -> Command {
    let mut helper = Command::new("/bin/bash");
    helper
        .args(["-c", include_str!("update_swap.sh"), "momo-swap"])
        .arg(std::process::id().to_string())
        .arg(staged)
        .arg(bundle)
        .arg(if relaunch { "1" } else { "0" })
        .arg(profile.join("updates/swap.log"))
        .arg(profile.join("app-started.json"))
        .arg(version)
        .args(std::env::args_os().skip(1))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    helper
}

#[allow(unsafe_code)]
pub fn launch(
    profile: &Path,
    staged: &Path,
    bundle: &Path,
    version: &str,
    relaunch: bool,
) -> io::Result<()> {
    let mut helper = command(profile, staged, bundle, version, relaunch);
    // SAFETY: setsid is async-signal-safe between fork and exec. Standard streams are already redirected.
    unsafe {
        helper.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    helper.spawn().map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;
    #[test]
    fn helper_waits_for_the_shell_and_preserves_relaunch_arguments() {
        let profile = Path::new("/test profile");
        let staged = Path::new("/test profile/updates/2.0/Momo.app");
        let bundle = Path::new("/My Apps/Momo.app");
        for relaunch in [false, true] {
            let cmd = command(profile, staged, bundle, "2.0", relaunch);
            let args: Vec<OsString> = cmd.get_args().map(Into::into).collect();
            assert_eq!(args[3], std::process::id().to_string().as_str());
            assert_eq!(args[4], staged);
            assert_eq!(args[5], bundle);
            assert_eq!(args[6], if relaunch { "1" } else { "0" });
            assert_eq!(args[7], profile.join("updates/swap.log"));
            assert_eq!(args[8], profile.join("app-started.json"));
            assert_eq!(args[9], "2.0");
            assert_eq!(&args[10..], std::env::args_os().skip(1).collect::<Vec<_>>());
        }
    }
}
