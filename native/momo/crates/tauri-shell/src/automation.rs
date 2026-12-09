use std::path::Path;

fn port(
    requested: Option<&str>,
    inspect: Option<&str>,
    test_profile: Option<&Path>,
    user_data: &Path,
) -> Result<Option<u16>, String> {
    let Some(requested) = requested else {
        return Ok(None);
    };
    if inspect != Some("1") {
        return Err("Native WebDriver requires the explicit Node test inspector".into());
    }
    let profile = test_profile
        .ok_or("Native WebDriver requires an explicit private test profile")?
        .canonicalize()
        .map_err(|_| "Native WebDriver test profile does not exist")?;
    if profile
        != user_data
            .canonicalize()
            .map_err(|_| "Native WebDriver user data does not exist")?
    {
        return Err("Native WebDriver test profile does not match this app's user data".into());
    }
    let port = requested
        .parse::<u16>()
        .ok()
        .filter(|port| *port >= 1024)
        .ok_or("Native WebDriver requires an explicit unprivileged TCP port")?;
    Ok(Some(port))
}

const DEBUG_PORT_ENV: &str = "MOMO_TEST_WEBVIEW2_DEBUG_PORT";

fn debug_port(requested: Option<&str>) -> Result<Option<u16>, String> {
    let Some(requested) = requested else {
        return Ok(None);
    };
    if !cfg!(windows) {
        return Err("The WebView2 debugging port exists on Windows only".into());
    }
    requested
        .parse::<u16>()
        .ok()
        .filter(|port| *port >= 1024)
        .map(Some)
        .ok_or_else(|| format!("{DEBUG_PORT_ENV} requires an explicit unprivileged TCP port"))
}

/// The Chromium switches a spec starts the app with that its WebView2 must honour too: fake media devices, which
/// dictation needs on a runner with no microphone. The GPU switch reaches WebView2 as `app.init`'s
/// `disableHardwareAcceleration`.
const FORWARDED_SWITCHES: [&str; 2] = [
    "use-fake-device-for-media-stream",
    "use-fake-ui-for-media-stream",
];

static SWITCHES: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

fn forwarded(init: &serde_json::Value) -> Vec<String> {
    init["switches"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|pair| {
            let name = pair.get(0)?.as_str()?;
            (pair.get(1).is_none_or(serde_json::Value::is_null)
                && FORWARDED_SWITCHES.contains(&name))
            .then(|| format!("--{name}"))
        })
        .collect()
}

/// Keeps the forwarded switches of `app.init` for the windows created after it.
pub fn remember_switches(init: &serde_json::Value) {
    *SWITCHES.lock().expect("switches") = forwarded(init);
}

/// The browser arguments a test build adds to the app's webviews: the DevTools port Playwright attaches to, when the
/// test asked for one, and the forwarded switches.
#[cfg(windows)]
pub fn browser_args() -> Result<Vec<String>, String> {
    let requested = std::env::var(DEBUG_PORT_ENV).ok();
    let mut args = Vec::new();
    if let Some(port) = debug_port(requested.as_deref())? {
        static ANNOUNCED: std::sync::Once = std::sync::Once::new();
        ANNOUNCED.call_once(|| eprintln!("[tauri-shell] test WebView2 debugging port {port}"));
        args.push(format!("--remote-debugging-port={port}"));
    }
    args.extend(SWITCHES.lock().expect("switches").iter().cloned());
    // Chromium's own log (`EBWebView/chrome_debug.log`) and NetLog (`tauri-webview/netlog.json`, events only) of the
    // app's WebView2; e2e keeps both with a failed test: why a first navigation can wait 10-30 s for the cookie store.
    args.push("--enable-logging".to_owned());
    let netlog = crate::runtime()
        .user_data
        .join("tauri-webview")
        .join("netlog.json");
    args.push(format!("--log-net-log=\"{}\"", netlog.display()));
    Ok(args)
}

pub fn install(
    builder: tauri::Builder<tauri::Wry>,
    user_data: &Path,
) -> Result<tauri::Builder<tauri::Wry>, String> {
    debug_port(std::env::var(DEBUG_PORT_ENV).ok().as_deref())?;
    let requested = std::env::var("MOMO_TEST_WEBDRIVER_PORT").ok();
    let inspect = std::env::var("MOMO_TEST_NODE_INSPECT").ok();
    let profile = std::env::var_os("MOMO_TEST_USER_DATA_DIR");
    match port(
        requested.as_deref(),
        inspect.as_deref(),
        profile.as_deref().map(Path::new),
        user_data,
    )? {
        Some(port) => Ok(builder.plugin(tauri_plugin_wdio_webdriver::init_with_port(port))),
        None => Ok(builder),
    }
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub fn probe_edit_menu(app: tauri::AppHandle, profile: &Path) {
    if std::env::var("RUNNER_ENVIRONMENT").as_deref() != Ok("github-hosted")
        || std::env::var("MOMO_TEST_EDIT_MENU").as_deref() != Ok("1")
        || std::env::var_os("MOMO_TEST_USER_DATA_DIR").as_deref() != Some(profile.as_os_str())
    {
        return;
    }
    let profile = profile.to_owned();
    std::thread::spawn(move || {
        for action in ["Copy", "Paste"] {
            let marker = profile.join(action);
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
            while !marker.is_file() {
                if std::time::Instant::now() > deadline {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            let _ = app.run_on_main_thread(move || {
                use objc2::{class, msg_send, runtime::AnyObject};
                use objc2_foundation::NSString;
                // SAFETY: on AppKit's main thread. Act on the installed menu, never on a named responder.
                unsafe {
                    let ns: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
                    let menu: *mut AnyObject = msg_send![ns, mainMenu];
                    if menu.is_null() {
                        return;
                    }
                    let edit: *mut AnyObject =
                        msg_send![menu, itemWithTitle: &*NSString::from_str("Edit")];
                    if edit.is_null() {
                        return;
                    }
                    let sub: *mut AnyObject = msg_send![edit, submenu];
                    if sub.is_null() {
                        return;
                    }
                    let index: isize =
                        msg_send![sub, indexOfItemWithTitle: &*NSString::from_str(action)];
                    if index >= 0 {
                        let _: () = msg_send![sub, performActionForItemAtIndex: index];
                    }
                }
            });
        }
    });
}

/// `MOMO_TEST_OPEN_EXTERNAL=<file>` (e2e's `launchShell` sets it for every app it starts): each URL the shell would hand
/// the system's handler is appended to that file as one JSON string per line instead, so no test opens a browser and a
/// spec reads what the app opened (`e2e/harness.ts` `watchExternalOpens`).
const OPEN_EXTERNAL_ENV: &str = "MOMO_TEST_OPEN_EXTERNAL";

/// What `external_open::open` answers when the test asked to record: `None` opens for real.
pub fn record_external(url: &str) -> Option<Result<(), String>> {
    let file = std::env::var_os(OPEN_EXTERNAL_ENV)?;
    Some(append_external(Path::new(&file), url))
}

/// The URL the system's handler would get (the same refusals), appended as one JSON line.
fn append_external(file: &Path, url: &str) -> Result<(), String> {
    use std::io::Write;
    let url = shell_core::shell_args::validate_external_url(url)?;
    let line = format!("{}\n", serde_json::Value::from(url));
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(file)
        .and_then(|mut log| log.write_all(line.as_bytes()))
        .map_err(|error| format!("could not record '{url}': {error}"))
}

/// Main's `shell.openExternal` (the host's `shell.openExternal` and `shell.openPageExternal`) while the test records:
/// what `shellops` would open goes through `external_open::open` instead. Anything else is handed back.
pub fn stub_open_external(call: crate::node_host::Call) -> Option<crate::node_host::Call> {
    let page = match call.method.as_str() {
        "shell.openPageExternal" => true,
        "shell.openExternal" => false,
        _ => return Some(call),
    };
    let url = call.str("url");
    let opens = url
        .as_deref()
        .is_some_and(|url| !page || shell_core::shell_args::page_external_url(url));
    let (Some(url), true, Some(_)) = (url, opens, std::env::var_os(OPEN_EXTERNAL_ENV)) else {
        return Some(call);
    };
    match crate::external_open::open(&url) {
        Ok(()) => call.ok(serde_json::json!({})),
        Err(why) => call.err("failed", why),
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{append_external, debug_port, forwarded, port};

    #[test]
    fn only_the_fake_media_switches_without_a_value_reach_webview2() {
        let init = serde_json::json!({"switches": [
            ["disable-gpu", null],
            ["use-fake-device-for-media-stream", null],
            ["use-fake-ui-for-media-stream", null],
            ["use-fake-ui-for-media-stream-x", null],
            ["remote-debugging-port", "1"],
            ["use-fake-device-for-media-stream", "path"],
        ]});
        assert_eq!(
            forwarded(&init),
            [
                "--use-fake-device-for-media-stream",
                "--use-fake-ui-for-media-stream"
            ]
        );
        assert!(forwarded(&serde_json::json!({})).is_empty());
    }
    use std::path::Path;

    #[test]
    fn debugging_port_is_an_explicit_unprivileged_port_on_windows_only() {
        assert_eq!(debug_port(None).unwrap(), None);
        if cfg!(windows) {
            assert_eq!(debug_port(Some("9333")).unwrap(), Some(9333));
            for invalid in ["0", "80", "65536", "localhost:9333", ""] {
                assert!(debug_port(Some(invalid)).is_err());
            }
        } else {
            assert!(debug_port(Some("9333")).is_err());
        }
    }

    #[test]
    fn ordinary_launch_does_not_open_a_driver_even_without_a_profile() {
        assert_eq!(port(None, None, None, Path::new("missing")).unwrap(), None);
    }

    #[test]
    fn driver_requires_test_inspector_and_the_exact_existing_profile() {
        let profile = std::env::temp_dir().canonicalize().unwrap();
        assert!(port(Some("4445"), None, Some(&profile), &profile).is_err());
        assert!(port(Some("4445"), Some("1"), None, &profile).is_err());
        assert!(
            port(
                Some("4445"),
                Some("1"),
                Some(&profile),
                &profile.join("missing-native-test-profile")
            )
            .is_err()
        );
        assert_eq!(
            port(Some("4445"), Some("1"), Some(&profile), &profile).unwrap(),
            Some(4445)
        );
        for invalid in ["0", "80", "65536", "localhost:4445"] {
            assert!(port(Some(invalid), Some("1"), Some(&profile), &profile).is_err());
        }
    }

    #[test]
    fn a_recorded_opening_is_one_json_line_and_refused_like_the_real_one() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("opened.jsonl");
        append_external(&file, "https://example.com/a?b=\"c\"").unwrap_err();
        append_external(&file, " https://example.com/a ").unwrap();
        append_external(&file, "mailto:dev@example.com").unwrap();
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "\"https://example.com/a\"\n\"mailto:dev@example.com\"\n"
        );
    }
}
