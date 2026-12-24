//! `macPermissions.*` (PROTOCOL.md §9): the macOS grants Momo shows in Settings › Device permissions and a failed
//! computer-use step. They were `src/main/mac-permissions.ts`; TCC reads and asks belong to the signed app (TCC's
//! responsible process), so the shell keeps them. Momo never asks on its own: only the person's button does.
//!
//! - `macPermissions.status {agentDesktop?}` → the status object, or null off macOS.
//! - `macPermissions.request {permission, paneOnly?, agentDesktop?}` → the status after the ask and the pane.
//! - `macPermissions.openPane {pane}` → null once the pane is on its way: `ui.open_system_privacy` for an agent.
//!
//! `agentDesktop` is the executable sessions run (bundled, or a newer managed copy; main picks it through the core's
//! `setup.pickAgentDesktop`), or null. Every call runs on a worker thread: agent-desktop may take seconds.

// Off macOS only the handler's null answers run; the decisions stay compiled for their tests.
#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

use std::path::Path;

use serde_json::{Value, json};

use crate::host::Call;
use crate::wire::WireError;

/// The two grants a computer-use step needs (`COMPUTER_USE_PERMISSIONS`).
const COMPUTER_USE: [&str; 2] = ["accessibility", "screen"];

/// Every permission Settings lists (`MAC_PERMISSIONS`, `src/shared/mac-permissions.ts`).
const ALL: [&str; 6] = [
    "accessibility",
    "screen",
    "full_disk_access",
    "files_and_folders",
    "automation",
    "microphone",
];

/// The OS, as the decisions below read it. Each call may block.
pub(crate) trait Mac {
    /// Runs `agent-desktop` with `args`; its stdout, or why it could not run, exited non-zero or outlasted its bound.
    fn run(&self, executable: &Path, args: &[&str]) -> Result<String, String>;
    /// `AXIsProcessTrustedWithOptions` (prompting when `prompt`).
    fn accessibility_trusted(&self, prompt: bool) -> Option<bool>;
    /// `CGPreflightScreenCaptureAccess`.
    fn screen_granted(&self) -> Option<bool>;
    /// Read microphone access or request it. None when unknown.
    fn microphone_permission(&self, request: bool) -> Option<bool>;
    fn open_pane(&self, url: &str);
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct ComputerUse {
    accessibility: Option<bool>,
    screen: Option<bool>,
}

/// `agent-desktop permissions` as it prints it: `{data: {accessibility: {state}, screen_recording: {state}}}`.
fn parse_agent_desktop(stdout: &str) -> Option<ComputerUse> {
    let parsed: Value = serde_json::from_str(stdout).ok()?;
    let grant = |name: &str| match parsed["data"][name]["state"].as_str() {
        Some("granted") => Some(true),
        Some("denied") => Some(false),
        _ => None,
    };
    Some(ComputerUse {
        accessibility: grant("accessibility"),
        screen: grant("screen_recording"),
    })
}

/// The System Settings pane with a permission's switch, by Settings' name for it or the one `ui.open_system_privacy`
/// lists (`agentctl/app/catalog.rs`). None for a name neither has.
fn pane_url(name: &str) -> Option<String> {
    let anchor = match name {
        "accessibility" => "Privacy_Accessibility",
        "screen" | "screen_recording" => "Privacy_ScreenCapture",
        "input_monitoring" => "Privacy_ListenEvent",
        "automation" => "Privacy_Automation",
        "full_disk_access" => "Privacy_AllFiles",
        "files_and_folders" => "Privacy_FilesAndFolders",
        "microphone" => "Privacy_Microphone",
        "camera" => "Privacy_Camera",
        _ => return None,
    };
    Some(format!(
        "x-apple.systempreferences:com.apple.preference.security?{anchor}"
    ))
}

/// Accessibility and Screen & System Audio Recording for computer use. Both engines run under Momo, so macOS checks
/// Momo's grant for either. The state is read by a fresh `agent-desktop permissions` when it is installed (the
/// engine's own view, and a new process each time, so a switch the person just turned on reads granted); without
/// it, the shell's own reading.
fn computer_status(mac: &dyn Mac, agent_desktop: Option<&Path>) -> ComputerUse {
    let read = agent_desktop
        .and_then(|exe| mac.run(exe, &["permissions"]).ok())
        .and_then(|stdout| parse_agent_desktop(&stdout));
    ComputerUse {
        accessibility: read
            .and_then(|r| r.accessibility)
            .or_else(|| mac.accessibility_trusted(false)),
        screen: read.and_then(|r| r.screen).or_else(|| mac.screen_granted()),
    }
}

/// The status object Settings shows. Automation is granted per receiving app, Files and Folders per folder; Full Disk
/// Access has no public preflight.
pub(crate) fn status(mac: &dyn Mac, agent_desktop: Option<&Path>) -> Value {
    let computer = computer_status(mac, agent_desktop);
    json!({
        "accessibility": computer.accessibility,
        "screen": computer.screen,
        "microphone": mac.microphone_permission(false),
        "automation": null,
        "full_disk_access": null,
        "files_and_folders": null,
    })
}

/// Asks macOS for one computer-use grant. Accessibility through the prompting trust check; Screen Recording through
/// `agent-desktop permissions --request`, whose request reaches tccd as Momo's (it lists Momo and shows the prompt; a
/// capture request from the shell itself never did, measured on macOS 27).
fn ask(mac: &dyn Mac, permission: &str, agent_desktop: Option<&Path>) {
    if permission == "accessibility" {
        mac.accessibility_trusted(true);
    } else if let Some(exe) = agent_desktop {
        // One that could not ask leaves the pane, which opens either way.
        let _ = mac.run(exe, &["permissions", "--request"]);
    }
}

/// The person's button: ask macOS (it lists Momo and prompts once), then open the pane with the switch. A grant
/// macOS answers at once needs no pane.
pub(crate) fn request(
    mac: &dyn Mac,
    permission: &str,
    pane_only: bool,
    agent_desktop: Option<&Path>,
) -> Value {
    if !pane_only {
        if let Some(asked) = COMPUTER_USE.into_iter().find(|p| *p == permission) {
            ask(mac, asked, agent_desktop);
        } else if permission == "microphone" && mac.microphone_permission(true) == Some(true) {
            return status(mac, agent_desktop);
        }
    }
    if let Some(url) = pane_url(permission) {
        mac.open_pane(&url);
    }
    status(mac, agent_desktop)
}

fn agent_desktop_param(params: &Value) -> Option<&Path> {
    params["agentDesktop"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(Path::new)
}

/// Settings and a hosted tab use the same worker-side implementation.
pub(crate) fn core_ask(method: &str, params: &Value) -> Result<Value, WireError> {
    if method == "macPermissions.openPane" {
        let url = params["pane"]
            .as_str()
            .and_then(pane_url)
            .ok_or_else(|| WireError::invalid("Unknown Privacy & Security pane"))?;
        #[cfg(target_os = "macos")]
        os::Os.open_pane(&url);
        #[cfg(not(target_os = "macos"))]
        let _ = url;
        return Ok(Value::Null);
    }
    let permission = match method {
        "macPermissions.status" => None,
        "macPermissions.request" => Some(
            params["permission"]
                .as_str()
                .filter(|p| ALL.contains(p))
                .ok_or_else(|| WireError::invalid("Unknown macOS permission"))?,
        ),
        _ => return Err(WireError::new("unknown_method", method)),
    };
    #[cfg(target_os = "macos")]
    {
        let exe = agent_desktop_param(params);
        Ok(match permission {
            Some(name) => request(&os::Os, name, params["paneOnly"] == true, exe),
            None => status(&os::Os, exe),
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = permission;
        Ok(Value::Null)
    }
}

pub fn handle(call: Call) {
    let method = call.method.clone();
    if !matches!(
        method.as_str(),
        "macPermissions.status" | "macPermissions.request" | "macPermissions.openPane"
    ) {
        call.unsupported();
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("mac-permissions".into())
        .spawn(move || serve(call));
    if let Err(error) = spawned {
        crate::log::log(
            "macPermissions.thread_failed",
            json!({"error": error.to_string()}),
        );
    }
}

fn serve(call: Call) {
    match core_ask(&call.method, &call.params) {
        Ok(value) => call.ok(value),
        Err(error) => call.err(&error.code, error.message),
    }
}

#[cfg(target_os = "macos")]
mod os {
    use std::io::Read;
    use std::path::Path;
    use std::process::{Command, Stdio};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use serde_json::json;

    use shell_core::sys_mac::desk as native;

    /// How long one agent-desktop run may take.
    const RUN_BOUND: Duration = Duration::from_secs(30);
    /// How long a native permission read or ask may take before it reads unknown (an ask waits for the person).
    const NATIVE_BOUND: Duration = Duration::from_secs(120);

    pub(super) struct Os;

    /// Runs `work` on the UI thread and waits for its answer.
    fn on_ui<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
        let (tx, rx) = mpsc::channel();
        crate::ui::run(move || {
            let _ = tx.send(work());
        });
        rx.recv_timeout(NATIVE_BOUND).ok()
    }

    impl super::Mac for Os {
        fn run(&self, executable: &Path, args: &[&str]) -> Result<String, String> {
            let mut child = Command::new(executable)
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| format!("{}: {e}", executable.display()))?;
            let mut stdout = child.stdout.take().ok_or("agent-desktop has no stdout")?;
            let reader = std::thread::spawn(move || {
                let mut text = String::new();
                stdout.read_to_string(&mut text).map(|_| text)
            });
            let started = Instant::now();
            let status = loop {
                if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
                    break status;
                }
                if started.elapsed() > RUN_BOUND {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("agent-desktop outlasted its bound".into());
                }
                std::thread::sleep(Duration::from_millis(50));
            };
            let text = reader
                .join()
                .map_err(|_| "agent-desktop reader panicked")?
                .map_err(|e| e.to_string())?;
            if !status.success() {
                return Err(format!("agent-desktop exited with {status}"));
            }
            Ok(text)
        }

        fn accessibility_trusted(&self, prompt: bool) -> Option<bool> {
            on_ui(move || native::accessibility_trusted(prompt))
        }

        fn screen_granted(&self) -> Option<bool> {
            on_ui(|| native::media_access_status("screen") == "granted")
        }

        fn microphone_permission(&self, request: bool) -> Option<bool> {
            let (tx, rx) = mpsc::channel();
            let tx = std::sync::Mutex::new(tx);
            let reply = move |granted: Option<bool>| {
                let _ = tx.lock().map(|tx| tx.send(granted));
            };
            crate::ui::run(move || native::microphone_permission(request, reply));
            rx.recv_timeout(NATIVE_BOUND).ok().flatten()
        }

        fn open_pane(&self, url: &str) {
            let url = url.to_string();
            crate::ui::run(move || {
                if let Err(error) = crate::external_open::open(&url) {
                    crate::log::log("macPermissions.open_pane_failed", json!({"error": error}));
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    const AGENT_DESKTOP: &str = "/tools/agent-desktop/agent-desktop";

    /// agent-desktop's `permissions` envelope (1.2.0).
    fn envelope(accessibility: &str, screen: &str) -> String {
        json!({"version": "2.6", "ok": true, "command": "permissions", "data": {
            "accessibility": {"state": accessibility}, "automation": {"state": "unknown"},
            "screen_recording": {"state": screen}}})
        .to_string()
    }

    /// A Mac where the person may flip the switches between calls, as in System Settings.
    struct Fake {
        accessibility: RefCell<bool>,
        screen: RefCell<bool>,
        runs: RefCell<Vec<Vec<String>>>,
        panes: RefCell<Vec<String>>,
        trust_prompts: RefCell<Vec<bool>>,
        microphone_calls: RefCell<Vec<bool>>,
        microphone: Option<bool>,
        run_answer: Option<Result<String, String>>,
        trust_fails: bool,
    }

    impl Fake {
        fn new() -> Self {
            Self {
                accessibility: RefCell::new(true),
                screen: RefCell::new(false),
                runs: RefCell::default(),
                panes: RefCell::default(),
                trust_prompts: RefCell::default(),
                microphone_calls: RefCell::default(),
                microphone: None,
                run_answer: None,
                trust_fails: false,
            }
        }
        fn requests(&self) -> usize {
            self.runs
                .borrow()
                .iter()
                .filter(|r| r.iter().any(|a| a == "--request"))
                .count()
        }
    }

    impl Mac for Fake {
        fn run(&self, executable: &Path, args: &[&str]) -> Result<String, String> {
            let mut run = vec![executable.display().to_string()];
            run.extend(args.iter().map(|a| a.to_string()));
            self.runs.borrow_mut().push(run);
            if let Some(answer) = &self.run_answer {
                return answer.clone();
            }
            let state = |on: bool| if on { "granted" } else { "denied" };
            Ok(envelope(
                state(*self.accessibility.borrow()),
                state(*self.screen.borrow()),
            ))
        }
        fn accessibility_trusted(&self, prompt: bool) -> Option<bool> {
            self.trust_prompts.borrow_mut().push(prompt);
            (!self.trust_fails).then(|| *self.accessibility.borrow())
        }
        fn screen_granted(&self) -> Option<bool> {
            Some(*self.screen.borrow())
        }
        fn microphone_permission(&self, request: bool) -> Option<bool> {
            self.microphone_calls.borrow_mut().push(request);
            self.microphone
        }
        fn open_pane(&self, url: &str) {
            self.panes.borrow_mut().push(url.to_string());
        }
    }

    fn exe() -> Option<&'static Path> {
        Some(Path::new(AGENT_DESKTOP))
    }

    #[test]
    fn status_reads_a_fresh_agent_desktop_each_time() {
        let mac = Fake::new();
        assert_eq!(status(&mac, exe())["screen"], json!(false));
        *mac.screen.borrow_mut() = true;
        assert_eq!(status(&mac, exe())["screen"], json!(true));
        assert_eq!(mac.runs.borrow().len(), 2);
        assert_eq!(mac.runs.borrow()[0], vec![AGENT_DESKTOP, "permissions"]);
    }

    #[test]
    fn status_falls_back_without_agent_desktop_or_an_envelope() {
        let mac = Fake::new();
        *mac.screen.borrow_mut() = true;
        let read = status(&mac, None);
        assert_eq!(
            (read["accessibility"].clone(), read["screen"].clone()),
            (json!(true), json!(true))
        );
        let garbled = Fake {
            run_answer: Some(Ok("not json".into())),
            ..Fake::new()
        };
        *garbled.screen.borrow_mut() = true;
        assert_eq!(status(&garbled, exe())["screen"], json!(true));
        let failing = Fake {
            run_answer: Some(Err("timed out".into())),
            ..Fake::new()
        };
        assert_eq!(status(&failing, exe())["accessibility"], json!(true));
    }

    #[test]
    fn status_keeps_each_known_grant_when_another_probe_fails() {
        let mut mac = Fake {
            run_answer: Some(Ok(envelope("unknown", "granted"))),
            trust_fails: true,
            ..Fake::new()
        };
        mac.microphone = Some(true);
        assert_eq!(
            status(&mac, exe()),
            json!({"accessibility": null, "screen": true, "microphone": true,
                "automation": null, "full_disk_access": null, "files_and_folders": null})
        );
        assert_eq!(*mac.microphone_calls.borrow(), [false]);
    }

    #[test]
    fn request_asks_for_microphone_and_a_pane_alone_never_prompts() {
        let mut mac = Fake::new();
        mac.microphone = Some(true);
        request(&mac, "microphone", false, exe());
        assert!(mac.microphone_calls.borrow().contains(&true));
        assert!(mac.panes.borrow().is_empty());
        mac.microphone_calls.borrow_mut().clear();
        request(&mac, "microphone", true, exe());
        request(&mac, "screen", true, exe());
        assert!(mac.microphone_calls.borrow().iter().all(|request| !request));
        assert_eq!(mac.requests(), 0);
        assert_eq!(
            *mac.panes.borrow(),
            vec![
                "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone",
                "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture",
            ]
        );
    }

    #[test]
    fn request_asks_again_after_a_decline_and_opens_the_pane() {
        let mac = Fake::new();
        let read = request(&mac, "screen", false, exe());
        assert_eq!(read["screen"], json!(false));
        assert_eq!(
            *mac.runs.borrow(),
            vec![
                vec![AGENT_DESKTOP, "permissions", "--request"],
                vec![AGENT_DESKTOP, "permissions"],
            ]
        );
        assert_eq!(
            *mac.panes.borrow(),
            vec!["x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"]
        );
    }

    #[test]
    fn request_still_opens_the_pane_without_agent_desktop() {
        let mac = Fake::new();
        request(&mac, "screen", false, None);
        assert_eq!(mac.panes.borrow().len(), 1);
        let a = Fake::new();
        *a.accessibility.borrow_mut() = false;
        request(&a, "accessibility", false, exe());
        assert!(a.trust_prompts.borrow().contains(&true));
        assert_eq!(
            *a.panes.borrow(),
            vec!["x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"]
        );
    }

    #[test]
    fn an_agent_opens_only_a_listed_pane() {
        for (pane, anchor) in [
            ("accessibility", "Privacy_Accessibility"),
            ("screen_recording", "Privacy_ScreenCapture"),
            ("input_monitoring", "Privacy_ListenEvent"),
            ("automation", "Privacy_Automation"),
            ("full_disk_access", "Privacy_AllFiles"),
            ("files_and_folders", "Privacy_FilesAndFolders"),
            ("microphone", "Privacy_Microphone"),
            ("camera", "Privacy_Camera"),
        ] {
            assert!(pane_url(pane).unwrap().ends_with(anchor), "{pane}");
        }
        assert!(ALL.into_iter().all(|name| pane_url(name).is_some()));
        for pane in [json!({}), json!({"pane":"x-apple.systempreferences:other"})] {
            let refused = core_ask("macPermissions.openPane", &pane).unwrap_err();
            assert_eq!(refused.code, "invalid");
        }
    }
}
