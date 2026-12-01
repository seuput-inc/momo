//! The Preview's device screen (Orca's emulator pane, `emulator-pane/**`; FT71, FL56): the iOS Simulators booted on
//! this computer (`xcrun simctl`) and the Android devices `adb` sees, each one's screen as a continuous stream
//! (`stream.rs`: scrcpy's H.264 video for Android when scrcpy is installed, else a picture after each one the page
//! took), an Android tap or key, and text and keys typed into a Simulator (`sim_input.rs`). This only reads and drives
//! devices that already run: booting one is the agent's or the person's (the `momo-mobile-emulator` skill), and every
//! helper started here (`adb`, scrcpy's server, the Simulator keyboard helper) ends with its request or its stream.
//! Main hands over the login shell's `PATH` (a GUI app's own lacks Homebrew and the Android SDK); the SDK's usual
//! folders are tried after it.
//!
//! Direct core IPC `preview:device` (`ipc_device`), one `action` per call: `list` → `[{platform, id, name}]`;
//! `screen {platform, id}` → one PNG as base64; `tap {id, x, y}` (Android); `key {platform?, id, key}`; `text
//! {platform, id, text}` (iOS); `streamStart {platform, id, view, prefer?}`, `streamNext {stream, after}`,
//! `streamStop {stream}` (`stream.rs`). Nothing runs through a shell on this computer, and a device id is checked
//! before it reaches a command line (`device_id`).

mod sim_input;
mod stream;

use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use base64::Engine as _;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::sync::watch;

use crate::ipc::{Handled, IpcContext};
use crate::server::Fault;

/// A screen is a few MB at most; a listing or an input answers in a few KB.
const SCREEN_MAX: usize = 32 * 1024 * 1024;
const TEXT_MAX: usize = 1024 * 1024;
const WAIT: Duration = Duration::from_secs(10);
/// Windows' `CREATE_NO_WINDOW`, as every other core child is spawned (`sys.rs`).
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn failed(message: impl Into<String>) -> Fault {
    Fault::new("emulator_failed", message)
}

fn invalid(message: impl Into<String>) -> Fault {
    Fault::new("invalid_params", message)
}

/// Where the device tools run: the login shell's `PATH`, and the port adb's server answers on (5037; a test's own).
#[derive(Clone, Debug)]
pub(crate) struct Tools {
    path: String,
    adb_port: u16,
}

impl Tools {
    fn new(path: String) -> Tools {
        Tools {
            path,
            adb_port: ADB_SERVER,
        }
    }
}

/// `PATH` as main gave it, then the Android SDK's platform tools where Android Studio puts them.
fn search_path(path: &str) -> String {
    let mut dirs: Vec<PathBuf> = std::env::split_paths(path).collect();
    for root in [
        std::env::var_os("ANDROID_HOME"),
        std::env::var_os("ANDROID_SDK_ROOT"),
    ]
    .into_iter()
    .flatten()
    {
        dirs.push(PathBuf::from(root).join("platform-tools"));
    }
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        let home = PathBuf::from(home);
        dirs.push(home.join("Library/Android/sdk/platform-tools"));
        dirs.push(home.join("AppData/Local/Android/Sdk/platform-tools"));
    }
    std::env::join_paths(dirs)
        .map(|joined| joined.to_string_lossy().into_owned())
        .unwrap_or_else(|_| path.to_owned())
}

/// `bin` on `path` (and the SDK's folders), or `emulator_missing`.
fn find_tool(bin: &str, path: &str) -> Result<PathBuf, Fault> {
    std::env::split_paths(&search_path(path))
        .map(|dir| {
            dir.join(if cfg!(windows) {
                format!("{bin}.exe")
            } else {
                bin.to_owned()
            })
        })
        .find(|candidate| candidate.is_file())
        .ok_or_else(|| Fault::new("emulator_missing", format!("{bin} is not installed")))
}

/// One run of a device tool: no shell, `input` (or nothing) on its stdin, at most `max` bytes of stdout kept.
struct Run<'a> {
    bin: &'a str,
    args: &'a [&'a str],
    path: &'a str,
    max: usize,
    input: Option<&'a [u8]>,
    wait: Duration,
}

impl<'a> Run<'a> {
    fn new(bin: &'a str, args: &'a [&'a str], path: &'a str, max: usize) -> Run<'a> {
        Run {
            bin,
            args,
            path,
            max,
            input: None,
            wait: WAIT,
        }
    }

    /// Its stdout, or why it failed. A `stop` that turns true ends the tool at once (killed and reaped before this
    /// answers), as does the time running out: nothing it started outlives the call.
    async fn output(self, stop: Option<watch::Receiver<bool>>) -> Result<Vec<u8>, Fault> {
        let program = find_tool(self.bin, self.path)?;
        let mut command = Command::new(program);
        // No console window flashes up for each tool run (a GUI app's child gets one of its own on Windows).
        #[cfg(windows)]
        command.creation_flags(CREATE_NO_WINDOW);
        let mut child = command
            .args(self.args)
            .env("PATH", search_path(self.path))
            .stdin(if self.input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| failed(error.to_string()))?;
        let mut stdout = child.stdout.take().ok_or_else(|| failed("no output"))?;
        let mut stderr = child.stderr.take().ok_or_else(|| failed("no output"))?;
        let stdin = child.stdin.take();
        let (bin, max, input) = (self.bin, self.max, self.input);
        let io = async {
            let feed = async {
                if let (Some(mut stdin), Some(input)) = (stdin, input) {
                    let _ = stdin.write_all(input).await;
                    let _ = stdin.shutdown().await;
                }
            };
            let mut out = Vec::new();
            let mut err = Vec::new();
            let mut out_limited = (&mut stdout).take(max as u64 + 1);
            let mut err_limited = (&mut stderr).take(64 * 1024);
            let (read, _, ()) = tokio::join!(
                out_limited.read_to_end(&mut out),
                err_limited.read_to_end(&mut err),
                feed,
            );
            read.map_err(|error| failed(error.to_string()))?;
            if out.len() > max {
                return Err(failed(format!("{bin} wrote more than expected")));
            }
            Ok((out, err))
        };
        let stopped = async {
            match stop {
                Some(mut stop) => {
                    while !*stop.borrow_and_update() {
                        if stop.changed().await.is_err() {
                            std::future::pending::<()>().await;
                        }
                    }
                }
                None => std::future::pending::<()>().await,
            }
        };
        let outcome = tokio::select! {
            outcome = tokio::time::timeout(self.wait, io) => {
                outcome.map_err(|_| failed(format!("{bin} did not answer")))
            }
            () = stopped => Err(Fault::new("emulator_stopped", "Stopped")),
        };
        let (out, err) = match outcome {
            Ok(Ok(read)) => read,
            Ok(Err(fault)) | Err(fault) => {
                end_child(&mut child).await;
                return Err(fault);
            }
        };
        let status = match tokio::time::timeout(Duration::from_secs(2), child.wait()).await {
            Ok(status) => status.map_err(|error| failed(error.to_string()))?,
            Err(_) => {
                end_child(&mut child).await;
                return Err(failed(format!("{bin} did not finish")));
            }
        };
        if !status.success() {
            return Err(failed(String::from_utf8_lossy(&err).trim().to_owned()));
        }
        Ok(out)
    }
}

/// Kills `child` and reaps it, so its pid is gone when this returns.
async fn end_child(child: &mut tokio::process::Child) {
    let _ = child.start_kill();
    let _ = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
}

async fn run(bin: &str, args: &[&str], path: &str, max: usize) -> Result<Vec<u8>, Fault> {
    Run::new(bin, args, path, max).output(None).await
}

/// adb's server port. `adb` with no server running forks one that outlives its caller (and Momo), so adb runs here
/// only while a server someone else started answers.
const ADB_SERVER: u16 = 5037;

async fn adb_server_up(port: u16) -> bool {
    let connect = tokio::net::TcpStream::connect(("127.0.0.1", port));
    matches!(
        tokio::time::timeout(Duration::from_millis(300), connect).await,
        Ok(Ok(_))
    )
}

/// The Android devices of the running adb server; none, and no adb run, when no server answers.
async fn android_devices(tools: &Tools) -> Vec<Value> {
    if !adb_server_up(tools.adb_port).await {
        return Vec::new();
    }
    match run("adb", &["devices", "-l"], &tools.path, TEXT_MAX).await {
        Ok(listed) => adb_devices(&String::from_utf8_lossy(&listed)),
        Err(_) => Vec::new(),
    }
}

/// One `adb` run, only while its server runs (see `ADB_SERVER`).
async fn adb(
    tools: &Tools,
    run: Run<'_>,
    stop: Option<watch::Receiver<bool>>,
) -> Result<Vec<u8>, Fault> {
    if !adb_server_up(tools.adb_port).await {
        return Err(failed("The Android debug bridge is not running"));
    }
    run.output(stop).await
}

/// `simctl list devices booted -j`: each booted device by its UDID and name.
fn booted_simulators(listing: &str) -> Vec<Value> {
    let Ok(parsed) = serde_json::from_str::<Value>(listing) else {
        return Vec::new();
    };
    parsed["devices"]
        .as_object()
        .into_iter()
        .flat_map(|runtimes| runtimes.values())
        .filter_map(Value::as_array)
        .flatten()
        .filter(|device| device["state"] == "Booted")
        .filter_map(|device| {
            let udid = device["udid"].as_str()?;
            device_id(Platform::Ios, udid).ok()?;
            Some(json!({"platform": "ios", "id": udid,
                "name": device["name"].as_str().unwrap_or("Simulator")}))
        })
        .collect()
}

/// `adb devices -l`: each device ready for commands (`device`), named by its model.
fn adb_devices(listing: &str) -> Vec<Value> {
    listing
        .lines()
        .skip_while(|line| !line.starts_with("List of devices"))
        .skip(1)
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let serial = fields.next()?;
            if fields.next()? != "device" || device_id(Platform::Android, serial).is_err() {
                return None;
            }
            let model = fields
                .find_map(|field| field.strip_prefix("model:"))
                .map(|model| model.replace('_', " "))
                .unwrap_or_else(|| serial.to_owned());
            Some(json!({"platform": "android", "id": serial, "name": model}))
        })
        .collect()
}

async fn list(tools: &Tools) -> Vec<Value> {
    let mut list = Vec::new();
    if cfg!(target_os = "macos")
        && let Ok(listed) = run(
            "xcrun",
            &["simctl", "list", "devices", "booted", "-j"],
            &tools.path,
            TEXT_MAX,
        )
        .await
    {
        list.extend(booted_simulators(&String::from_utf8_lossy(&listed)));
    }
    list.extend(android_devices(tools).await);
    list
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Platform {
    Ios,
    Android,
}

/// A device id as `simctl` or `adb` names one, checked before it reaches a command line: a Simulator's is its UDID
/// (a UUID, nothing else); an Android serial is letters, digits and `.`, `_`, `:`, `-` (`emulator-5554`,
/// `192.168.1.5:5555`, an mDNS `adb-…._adb-tls-connect._tcp`), never an option (`-…`), never `..`, at most 200 long.
/// Neither can carry a shell or path metacharacter.
fn device_id(platform: Platform, id: &str) -> Result<&str, Fault> {
    let valid = match platform {
        Platform::Ios => is_uuid(id),
        Platform::Android => {
            !id.is_empty()
                && id.len() <= 200
                && !id.starts_with('-')
                && !id.contains("..")
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
        }
    };
    if valid {
        Ok(id)
    } else {
        Err(invalid("Invalid device"))
    }
}

fn is_uuid(id: &str) -> bool {
    let bytes = id.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(at, b)| match at {
            8 | 13 | 18 | 23 => *b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

/// One picture of the screen: PNG bytes. `stop` ends the helper at once (a stream that ends).
async fn capture(
    tools: &Tools,
    platform: Platform,
    id: &str,
    stop: Option<watch::Receiver<bool>>,
) -> Result<Vec<u8>, Fault> {
    let png = match platform {
        Platform::Ios => {
            Run::new(
                "xcrun",
                &["simctl", "io", id, "screenshot", "--type=png", "-"],
                &tools.path,
                SCREEN_MAX,
            )
            .output(stop)
            .await?
        }
        Platform::Android => {
            adb(
                tools,
                Run::new(
                    "adb",
                    &["-s", id, "exec-out", "screencap", "-p"],
                    &tools.path,
                    SCREEN_MAX,
                ),
                stop,
            )
            .await?
        }
    };
    if png_size(&png).is_none() {
        return Err(failed("The device sent no picture"));
    }
    Ok(png)
}

/// A PNG's width and height from its header; `None` for anything else.
fn png_size(png: &[u8]) -> Option<(u32, u32)> {
    if png.len() < 24 || !png.starts_with(b"\x89PNG\r\n\x1a\n") || &png[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes(png[16..20].try_into().ok()?);
    let height = u32::from_be_bytes(png[20..24].try_into().ok()?);
    (width > 0 && height > 0).then_some((width, height))
}

/// The keys a person presses: Android's hardware keys and, on both, the editing keys a text field takes.
fn android_key(key: &str) -> Option<&'static str> {
    Some(match key {
        "back" => "KEYCODE_BACK",
        "home" => "KEYCODE_HOME",
        "apps" => "KEYCODE_APP_SWITCH",
        "backspace" => "KEYCODE_DEL",
        "delete" => "KEYCODE_FORWARD_DEL",
        "enter" => "KEYCODE_ENTER",
        "tab" => "KEYCODE_TAB",
        "escape" => "KEYCODE_ESCAPE",
        "left" => "KEYCODE_DPAD_LEFT",
        "right" => "KEYCODE_DPAD_RIGHT",
        "up" => "KEYCODE_DPAD_UP",
        "down" => "KEYCODE_DPAD_DOWN",
        _ => return None,
    })
}

fn default_platform() -> Platform {
    Platform::Android
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "camelCase")]
enum IpcDeviceRequest {
    List,
    Screen {
        platform: Platform,
        id: String,
    },
    Tap {
        id: String,
        x: i64,
        y: i64,
    },
    Key {
        #[serde(default = "default_platform")]
        platform: Platform,
        id: String,
        key: String,
    },
    Text {
        platform: Platform,
        id: String,
        text: String,
    },
    #[serde(rename_all = "camelCase")]
    StreamStart {
        platform: Platform,
        id: String,
        view: String,
        #[serde(default)]
        prefer: Option<String>,
    },
    StreamNext {
        stream: u64,
        #[serde(default)]
        after: u64,
    },
    StreamStop {
        stream: u64,
    },
}

/// The grant a paired device needs to act on this computer's devices (`desktop-control`, "acting on the host's own
/// screen"): `preview:device`'s channel permission (`workspace`, IPC_POLICY) lets a phone watch them; a tap, a key or
/// text drives a device on the host as a person at it would, so a device whose owner took that grant away may only
/// watch. This computer's own windows (no `device_id`) always may.
const DRIVE_GRANT: &str = "desktop-control";

fn may_drive(ctx: &IpcContext) -> Result<(), Fault> {
    let Some(device) = ctx.caller.device_id.as_deref() else {
        return Ok(());
    };
    let granted = ctx.user_data.as_deref().is_some_and(|user_data| {
        crate::web::store::FileDevices::open(user_data)
            .get(device)
            .is_some_and(|paired| paired.grants.iter().any(|grant| grant == DRIVE_GRANT))
    });
    if granted {
        Ok(())
    } else {
        Err(Fault::new(
            "forbidden",
            format!("This device may not drive this computer's devices ({DRIVE_GRANT})"),
        ))
    }
}

/// Direct core IPC `preview:device` (see the module comment).
pub(crate) fn ipc_device(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let raw = args.into_iter().next().unwrap_or(Value::Null);
        let req: IpcDeviceRequest =
            serde_json::from_value(raw).map_err(|error| invalid(error.to_string()))?;
        let owner = ctx.caller.key.clone();
        match req {
            IpcDeviceRequest::List => {
                let tools = Tools::new(crate::tools::ipc::spawn_path().await);
                Ok(Some(Value::Array(list(&tools).await)))
            }
            IpcDeviceRequest::Screen { platform, id } => {
                let id = device_id(platform, &id)?;
                let tools = Tools::new(crate::tools::ipc::spawn_path().await);
                let png = capture(&tools, platform, id, None).await?;
                Ok(Some(Value::String(
                    base64::engine::general_purpose::STANDARD.encode(&png),
                )))
            }
            IpcDeviceRequest::Tap { id, x, y } => {
                let id = device_id(Platform::Android, &id)?;
                if !(0..=100_000).contains(&x) || !(0..=100_000).contains(&y) {
                    return Err(invalid("Tap coordinates out of range"));
                }
                may_drive(&ctx)?;
                let tools = Tools::new(crate::tools::ipc::spawn_path().await);
                let (x, y) = (x.to_string(), y.to_string());
                adb(
                    &tools,
                    Run::new(
                        "adb",
                        &["-s", id, "shell", "input", "tap", &x, &y],
                        &tools.path,
                        TEXT_MAX,
                    ),
                    None,
                )
                .await?;
                Ok(Some(Value::Null))
            }
            IpcDeviceRequest::Key { platform, id, key } => {
                let id = device_id(platform, &id)?;
                match platform {
                    Platform::Android => {
                        let code = android_key(&key).ok_or_else(|| invalid("Unknown key"))?;
                        may_drive(&ctx)?;
                        let tools = Tools::new(crate::tools::ipc::spawn_path().await);
                        adb(
                            &tools,
                            Run::new(
                                "adb",
                                &["-s", id, "shell", "input", "keyevent", code],
                                &tools.path,
                                TEXT_MAX,
                            ),
                            None,
                        )
                        .await?;
                    }
                    Platform::Ios => {
                        let ops = vec![sim_input::named_key(&key)?];
                        may_drive(&ctx)?;
                        let tools = Tools::new(crate::tools::ipc::spawn_path().await);
                        sim_input::send(&tools, ctx.user_data.as_deref(), id, &ops).await?;
                    }
                }
                Ok(Some(Value::Null))
            }
            IpcDeviceRequest::Text { platform, id, text } => {
                let id = device_id(platform, &id)?;
                if platform != Platform::Ios {
                    return Err(Fault::new(
                        "emulator_unsupported",
                        "Text is typed only into an iOS Simulator",
                    ));
                }
                let ops = sim_input::plan_text(&text)?;
                may_drive(&ctx)?;
                let tools = Tools::new(crate::tools::ipc::spawn_path().await);
                sim_input::send(&tools, ctx.user_data.as_deref(), id, &ops).await?;
                Ok(Some(Value::Null))
            }
            IpcDeviceRequest::StreamStart {
                platform,
                id,
                view,
                prefer,
            } => {
                let id = device_id(platform, &id)?.to_owned();
                if view.is_empty()
                    || view.len() > 64
                    || !view
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                {
                    return Err(invalid("Invalid view"));
                }
                let tools = Tools::new(crate::tools::ipc::spawn_path().await);
                let spec = stream::Spec {
                    platform,
                    id,
                    tools,
                    video: prefer.as_deref() != Some("frames"),
                    idle: stream::IDLE,
                };
                stream::registry()
                    .start(&owner, &view, spec)
                    .await
                    .map(Some)
            }
            IpcDeviceRequest::StreamNext { stream, after } => {
                let open = stream::registry().get(stream, &owner)?;
                Ok(Some(open.next(after, stream::POLL_WAIT).await))
            }
            IpcDeviceRequest::StreamStop { stream } => {
                stream::registry().stop(stream, &owner).await;
                Ok(Some(Value::Null))
            }
        }
    })
}

/// Ends every device stream and its helpers: the core is shutting down.
pub async fn stop_all_streams() {
    stream::registry().stop_all().await;
}

#[cfg(test)]
mod tests;
