//! A remote sign-in's CLI on Windows runs `momo-core` as its `BROWSER` (`accounts::store::cli_login_launch`): handed
//! the URL under the marker, it exits 0 at once, so the CLI neither opens a browser nor falls back to the system's.

#[cfg(windows)]
#[test]
fn momo_core_as_a_remote_sign_ins_browser_exits_0_without_starting_a_core() {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};
    for url in [
        "https://claude.ai/oauth/authorize?code=true&redirect_uri=http%3A%2F%2Flocalhost%3A1%2Fcallback",
        "\"https://claude.ai/oauth/authorize\"",
    ] {
        // A core would keep serving until its stdin closes; this one is held open.
        let mut child = Command::new(env!("CARGO_BIN_EXE_momo-core"))
            .arg(url)
            .env(momo_core::accounts::store::INERT_BROWSER_ENV, "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let started = Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if started.elapsed() > Duration::from_secs(20) {
                let _ = child.kill();
                panic!("momo-core kept running for {url}");
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        assert!(status.success(), "{url}: {status}");
        let output = child.wait_with_output().unwrap();
        assert!(output.stdout.is_empty(), "{url}");
    }
}
