use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::json;

use super::sim_input::{self, Op};
#[cfg(unix)]
use super::stream::Spec;
use super::stream::{self, Mode};
use super::*;
use crate::ipc::Caller;

fn scratch(name: &str) -> PathBuf {
    static COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("momo-emulator-{}-{name}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A tool on a test's PATH: `body` as a shell script.
#[cfg(unix)]
fn script(dir: &Path, name: &str, body: &str) {
    use std::os::unix::fs::PermissionsExt;
    let pending = dir.join(format!("{name}.tmp"));
    // Only this single-purpose child opens the inode for writing. Another test forking at the same
    // time cannot inherit a writable descriptor and make exec of the published file fail with ETXTBSY.
    let status = std::process::Command::new("/bin/sh")
        .args(["-c", r#"printf '%s' "$1" > "$0""#])
        .arg(&pending)
        .arg(format!("#!/bin/sh\nD='{}'\n{body}", dir.display()))
        .status()
        .unwrap();
    assert!(status.success());
    let file = std::fs::File::open(&pending).unwrap();
    file.set_permissions(std::fs::Permissions::from_mode(0o755))
        .unwrap();
    file.sync_all().unwrap();
    drop(file);
    std::fs::rename(pending, dir.join(name)).unwrap();
}

/// The test's folder first on PATH, then only the system's own tools (never a real adb, scrcpy or Homebrew).
fn tools(dir: &Path, adb_port: u16) -> Tools {
    Tools {
        path: format!("{}:/usr/bin:/bin", dir.display()),
        adb_port,
    }
}

/// A PNG's header at `width` x `height` (all `png_size` and the page read).
#[cfg(unix)]
fn png(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
    bytes.extend_from_slice(&width.to_be_bytes());
    bytes.extend_from_slice(&height.to_be_bytes());
    bytes.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
    bytes
}

/// A stand-in adb server: anything that answers on its port.
#[cfg(unix)]
async fn adb_server() -> (tokio::net::TcpListener, u16) {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let port = listener.local_addr().unwrap().port();
    (listener, port)
}

/// The fake adb every stream test runs: its arguments go to `adb.log`; files in its folder steer it.
#[cfg(unix)]
const FAKE_ADB: &str = r#"echo "$*" >> "$D/adb.log"
case "$*" in
  *"exec-out screencap"*)
    if [ -f "$D/fail" ]; then echo "device 'x' not found" >&2; exit 1; fi
    if [ -f "$D/hang" ]; then echo $$ > "$D/capture.pid"; echo $$ >> "$D/captures.log"; exec sleep 30; fi
    cat "$D/screen.png";;
  *" push "*) exit 0;;
  *"forward --remove"*) exit 0;;
  *"forward tcp:0"*) cat "$D/port";;
  *"shell wm size"*) echo "Physical size: 1080x2400";;
  *"app_process"*) echo $$ > "$D/server.pid"; exec sleep "$(cat "$D/server_life" 2>/dev/null || echo 30)";;
  *) exit 1;;
esac
"#;

#[cfg(unix)]
fn alive(pid: i32) -> bool {
    // Signal 0 only asks whether the pid exists (a reaped one does not).
    std::process::Command::new("/bin/kill")
        .args(["-0", &pid.to_string()])
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

#[cfg(unix)]
fn read_pid(file: &Path) -> Option<i32> {
    std::fs::read_to_string(file).ok()?.trim().parse().ok()
}

#[cfg(unix)]
async fn wait_for(file: &Path) -> i32 {
    for _ in 0..200 {
        if let Some(pid) = read_pid(file) {
            return pid;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("{} never appeared", file.display());
}

#[cfg(unix)]
fn count(dir: &Path, needle: &str) -> usize {
    std::fs::read_to_string(dir.join("adb.log"))
        .unwrap_or_default()
        .lines()
        .filter(|line| line.contains(needle))
        .count()
}

/// The stream registry is the process's one: its tests run one at a time, so a shutdown's `stop_all` ends only theirs.
#[cfg(unix)]
static REGISTRY_TESTS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The registry to this test alone, empty: a test that failed with streams running never reached its own stop, and
/// those streams would fail every later one with `emulator_stream_limit` (macOS CI run 47038798160: one timing
/// failure turned into five).
#[cfg(unix)]
async fn registry_to_myself() -> tokio::sync::MutexGuard<'static, ()> {
    let serial = REGISTRY_TESTS.lock().await;
    stream::registry().stop_all().await;
    serial
}

#[cfg(unix)]
fn frames_spec(dir: &Path, port: u16, id: &str) -> Spec {
    Spec {
        platform: Platform::Android,
        id: id.to_owned(),
        tools: tools(dir, port),
        video: false,
        idle: stream::IDLE,
    }
}

fn ctx(device_id: Option<&str>, user_data: Option<PathBuf>) -> IpcContext {
    IpcContext {
        caller: Caller {
            key: "w-emulator-test".into(),
            window: Some(1),
            conn_id: None,
            device_id: device_id.map(str::to_owned),
            schedule_reservation_id: None,
            native_window: None,
        },
        user_data,
    }
}

/// With no adb server answering, the listing runs no adb at all (it would fork a server that outlives Momo):
/// the `adb` on this PATH would record any run.
#[cfg(unix)]
#[tokio::test]
async fn no_adb_runs_while_no_adb_server_answers() {
    let closed = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = closed.local_addr().unwrap().port();
    drop(closed);
    let dir = scratch("no-server");
    script(&dir, "adb", "touch \"$D/ran\"\n");
    assert!(android_devices(&tools(&dir, port)).await.is_empty());
    assert!(!dir.join("ran").exists());
    let (server, port) = adb_server().await;
    assert!(adb_server_up(port).await);
    drop(server);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn lists_only_booted_simulators_and_ready_android_devices() {
    let simctl = r#"{"devices":{"com.apple.CoreSimulator.SimRuntime.iOS-18-0":[
        {"udid":"A1B2C3D4-0000-4000-8000-00000000000A","name":"iPhone 16","state":"Booted"},
        {"udid":"-help","name":"Odd","state":"Booted"},
        {"udid":"B2B2C3D4-0000-4000-8000-00000000000B","name":"iPad","state":"Shutdown"}]}}"#;
    assert_eq!(
        booted_simulators(simctl),
        vec![
            json!({"platform":"ios","id":"A1B2C3D4-0000-4000-8000-00000000000A","name":"iPhone 16"})
        ]
    );
    let adb = "* daemon started successfully\nList of devices attached\n\
        emulator-5554          device product:sdk_gphone64 model:sdk_gphone64_arm64 device:emu64a transport_id:1\n\
        R58M123                unauthorized usb:1-1 transport_id:2\n\
        bad;id                 device model:x\n\n";
    assert_eq!(
        adb_devices(adb),
        vec![json!({"platform":"android","id":"emulator-5554","name":"sdk gphone64 arm64"})]
    );
}

#[test]
fn a_device_id_is_never_an_option_a_path_or_shell_text() {
    for good in [
        "emulator-5554",
        "R58M123ABC",
        "192.168.1.5:5555",
        "adb-R58M123-AbCdEf._adb-tls-connect._tcp",
    ] {
        assert!(device_id(Platform::Android, good).is_ok(), "{good}");
    }
    for bad in [
        "",
        "-s",
        "--help",
        "a b",
        "a;rm -rf ~",
        "$(id)",
        "`id`",
        "a|b",
        "a&b",
        "../etc",
        "a/b",
        "a\\b",
        "a\nb",
        "a'b",
        "a\"b",
        &"x".repeat(201),
    ] {
        assert!(device_id(Platform::Android, bad).is_err(), "{bad:?}");
    }
    assert!(device_id(Platform::Ios, "A1B2C3D4-0000-4000-8000-00000000000a").is_ok());
    for bad in [
        "booted",
        "-help",
        "A1B2C3D4-0000-4000-8000-00000000000A;",
        "A1B2C3D4-0000-4000-8000-00000000000",
        "../A1B2C3D4-0000-4000-8000-0000000000",
        "A1B2C3D4_0000_4000_8000_00000000000A",
        "emulator-5554",
    ] {
        assert!(device_id(Platform::Ios, bad).is_err(), "{bad:?}");
    }
}

#[tokio::test]
async fn ipc_device_rejects_bad_requests() {
    let bad = [
        json!({}),
        json!({"action": "tap", "id": "emu", "x": -1, "y": 0}),
        json!({"action": "tap", "id": "-s", "x": 1, "y": 0}),
        json!({"action": "key", "id": "emu", "key": "power"}),
        json!({"action": "key", "platform": "ios", "id": "A1B2C3D4-0000-4000-8000-00000000000A", "key": "home"}),
        json!({"action": "screen", "platform": "web", "id": "emu"}),
        json!({"action": "screen", "platform": "ios", "id": "booted"}),
        json!({"action": "text", "platform": "android", "id": "emu", "text": "hi"}),
        json!({"action": "text", "platform": "ios", "id": "A1B2C3D4-0000-4000-8000-00000000000A", "text": "a\u{7}"}),
        json!({"action": "text", "platform": "ios", "id": "A1B2C3D4-0000-4000-8000-00000000000A", "text": ""}),
        json!({"action": "streamStart", "platform": "android", "id": "emu", "view": "a b"}),
        json!({"action": "streamStart", "platform": "android", "id": "emu", "view": ""}),
        json!({"action": "streamNext", "stream": 999_999_999u64}),
    ];
    for request in bad {
        assert!(
            ipc_device(ctx(None, None), vec![request.clone()])
                .await
                .is_err(),
            "{request}"
        );
    }
    let text = ipc_device(
        ctx(None, None),
        vec![json!({"action": "text", "platform": "android", "id": "emu", "text": "hi"})],
    )
    .await
    .unwrap_err();
    assert_eq!(text.code, "emulator_unsupported");
}

/// A paired device may watch this computer's devices (`workspace`) but drives them only with `desktop-control`: one
/// unknown to the device list (or with no list at all) is refused before any tool runs.
#[tokio::test]
async fn a_paired_device_without_desktop_control_only_watches() {
    let user_data = scratch("grants");
    for request in [
        json!({"action": "tap", "id": "emulator-5554", "x": 1, "y": 2}),
        json!({"action": "key", "id": "emulator-5554", "key": "back"}),
        json!({"action": "text", "platform": "ios", "id": "A1B2C3D4-0000-4000-8000-00000000000A", "text": "hi"}),
    ] {
        for user_data in [None, Some(user_data.clone())] {
            let refused = ipc_device(ctx(Some("phone-1"), user_data), vec![request.clone()])
                .await
                .unwrap_err();
            assert_eq!(refused.code, "forbidden", "{request}");
        }
    }
    assert!(may_drive(&ctx(None, None)).is_ok());
    let _ = std::fs::remove_dir_all(user_data);
}

#[test]
fn text_is_typed_as_keys_and_anything_else_is_pasted() {
    let key = |usage, modifiers| Op::Key { usage, modifiers };
    assert_eq!(
        sim_input::plan_text("Hi!\r\n").unwrap(),
        vec![key(0x0b, 1), key(0x0c, 0), key(0x1e, 1), key(0x28, 0)]
    );
    assert_eq!(
        sim_input::plan_text("a한글b\t日本🙂").unwrap(),
        vec![
            key(0x04, 0),
            Op::Paste("한글".into()),
            key(0x05, 0),
            key(0x2b, 0),
            Op::Paste("日本🙂".into()),
        ]
    );
    assert_eq!(
        sim_input::plan_text("a\rb").unwrap(),
        vec![key(0x04, 0), key(0x28, 0), key(0x05, 0)]
    );
    for refused in [
        "",
        "a\u{0}b",
        "\u{1b}[2J",
        "a\u{7f}",
        "\u{85}",
        "a\u{2028}b",
    ] {
        assert!(sim_input::plan_text(refused).is_err(), "{refused:?}");
    }
    assert!(sim_input::plan_text(&"x".repeat(sim_input::TEXT_CHARS)).is_ok());
    assert!(sim_input::plan_text(&"가".repeat(sim_input::TEXT_CHARS + 1)).is_err());
    assert_eq!(sim_input::named_key("backspace").unwrap(), key(0x2a, 0));
    assert_eq!(sim_input::named_key("enter").unwrap(), key(0x28, 0));
    assert!(sim_input::named_key("power").is_err());
    assert_eq!(android_key("backspace"), Some("KEYCODE_DEL"));
    assert_eq!(android_key("power"), None);
}

/// The fake helper: says `ready`, logs each line and answers `ok` (or `err` for usage 99), ends at its stdin's end.
#[cfg(unix)]
fn fake_keyboard(dir: &Path) -> sim_input::Helper {
    script(
        dir,
        "keyboard",
        r#"echo $$ > "$D/keyboard.pid"
echo "$1 $2 $3" > "$D/keyboard.args"
if [ -f "$D/refuse" ]; then echo "err The Simulator is not booted"; exit 1; fi
echo ready
while IFS= read -r line; do
  echo "$line" >> "$D/keys.log"
  if [ -f "$D/deaf" ]; then exec sleep 30; fi
  case "$line" in *" 99 "*) echo "err The Simulator did not take the key";; *) echo ok;; esac
done
"#,
    );
    script(
        dir,
        "xcrun",
        r#"echo "$*" >> "$D/xcrun.log"
case "$*" in
  "simctl pbpaste "*) printf 'held before';;
  "simctl pbcopy "*) cat >> "$D/pasteboard.log"; echo "|" >> "$D/pasteboard.log";;
  *) exit 1;;
esac
"#,
    );
    sim_input::Helper {
        binary: dir.join("keyboard"),
        developer_dir: "/Applications/Xcode.app/Contents/Developer".into(),
        simulator_kit: "/nowhere/SimulatorKit".into(),
    }
}

const UDID: &str = "A1B2C3D4-0000-4000-8000-00000000000A";

/// `sim_input::WAITS` cut down for a test that runs them out: a deaf helper's key and end, the paste settle.
#[cfg(unix)]
const SHORT_WAITS: sim_input::Waits = sim_input::Waits {
    key: Duration::from_millis(400),
    finish: Duration::from_millis(200),
    paste_settle: Duration::from_millis(100),
};

#[cfg(unix)]
#[tokio::test]
async fn text_reaches_the_simulator_keyboard_and_the_pasteboard_is_put_back() {
    let dir = scratch("sim-text");
    let helper = fake_keyboard(&dir);
    let ops = sim_input::plan_text("a한b\n").unwrap();
    sim_input::send_with(&tools(&dir, 1), &helper, UDID, &ops)
        .await
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.join("keys.log")).unwrap(),
        "key 4 0\nkey 25 2\nkey 5 0\nkey 40 0\n"
    );
    // The run of Korean went onto the Simulator's pasteboard, which then got back what it held.
    assert_eq!(
        std::fs::read_to_string(dir.join("pasteboard.log")).unwrap(),
        "한|\nheld before|\n"
    );
    let xcrun = std::fs::read_to_string(dir.join("xcrun.log")).unwrap();
    assert!(xcrun.lines().all(|line| line.ends_with(UDID)), "{xcrun}");
    assert!(
        std::fs::read_to_string(dir.join("keyboard.args"))
            .unwrap()
            .starts_with(UDID)
    );
    let pid = read_pid(&dir.join("keyboard.pid")).unwrap();
    assert!(!alive(pid), "the keyboard helper outlived its request");
    // ASCII alone never touches a pasteboard.
    std::fs::remove_file(dir.join("xcrun.log")).unwrap();
    sim_input::send_with(
        &tools(&dir, 1),
        &helper,
        UDID,
        &sim_input::plan_text("ok").unwrap(),
    )
    .await
    .unwrap();
    assert!(!dir.join("xcrun.log").exists());
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(unix)]
#[tokio::test]
async fn a_failing_or_deaf_simulator_keyboard_is_reported_and_ended() {
    let dir = scratch("sim-fail");
    let helper = fake_keyboard(&dir);
    std::fs::write(dir.join("refuse"), "").unwrap();
    let refused = sim_input::send_with(
        &tools(&dir, 1),
        &helper,
        UDID,
        &[Op::Key {
            usage: 4,
            modifiers: 0,
        }],
    )
    .await
    .unwrap_err();
    assert_eq!(refused.message, "The Simulator is not booted");
    std::fs::remove_file(dir.join("refuse")).unwrap();
    let key = sim_input::send_with(
        &tools(&dir, 1),
        &helper,
        UDID,
        &[Op::Key {
            usage: 99,
            modifiers: 0,
        }],
    )
    .await
    .unwrap_err();
    assert_eq!(key.message, "The Simulator did not take the key");
    // A helper that stops answering is killed: the request fails, and its pid is gone.
    std::fs::write(dir.join("deaf"), "").unwrap();
    let started = std::time::Instant::now();
    let deaf = sim_input::send_within(
        &tools(&dir, 1),
        &helper,
        UDID,
        &sim_input::plan_text("한").unwrap(),
        SHORT_WAITS,
    )
    .await
    .unwrap_err();
    assert!(deaf.message.contains("did not answer"), "{}", deaf.message);
    assert!(started.elapsed() < Duration::from_secs(10));
    let pid = read_pid(&dir.join("keyboard.pid")).unwrap();
    assert!(!alive(pid));
    // Even then, the pasteboard got back what it held.
    assert!(
        std::fs::read_to_string(dir.join("pasteboard.log"))
            .unwrap()
            .ends_with("held before|\n")
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(not(target_os = "macos"))]
#[tokio::test]
async fn text_without_a_mac_says_so() {
    let dir = scratch("no-mac");
    let fault = sim_input::send(&tools(&dir, 1), Some(&dir), UDID, &[])
        .await
        .unwrap_err();
    assert_eq!(fault.code, "emulator_unsupported");
    let _ = std::fs::remove_dir_all(dir);
}

/// The real helper, compiled with this Mac's Xcode: it loads CoreSimulator and SimulatorKit and refuses an unknown
/// UDID; with a Simulator booted it types into it. Runs only with `MOMO_LIVE_SIMULATOR=1` (a compile takes a while).
#[tokio::test]
async fn live_simulator_keyboard() {
    if !cfg!(target_os = "macos") || std::env::var_os("MOMO_LIVE_SIMULATOR").is_none() {
        return;
    }
    let dir = scratch("live-sim");
    let path = std::env::var("PATH").unwrap_or_default();
    let live = Tools::new(path);
    let unknown = sim_input::send(
        &live,
        Some(&dir),
        "00000000-0000-4000-8000-000000000000",
        &[Op::Key {
            usage: 4,
            modifiers: 0,
        }],
    )
    .await
    .unwrap_err();
    assert_eq!(unknown.message, "No Simulator has this id", "{unknown:?}");
    let booted = list(&live).await;
    if let Some(device) = booted.iter().find(|device| device["platform"] == "ios") {
        let udid = device["id"].as_str().unwrap();
        sim_input::send(
            &live,
            Some(&dir),
            udid,
            &sim_input::plan_text("momo 한글\n").unwrap(),
        )
        .await
        .unwrap();
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn video_helpers_read_what_scrcpy_and_adb_say() {
    let config = [
        0, 0, 0, 1, 0x67, 0x64, 0x00, 0x1f, 0xac, 0, 0, 0, 1, 0x68, 0xee,
    ];
    assert_eq!(stream::avc_codec(&config).as_deref(), Some("avc1.64001f"));
    assert_eq!(stream::avc_codec(&[0, 0, 1, 0x68, 1, 2, 3]), None);
    assert_eq!(
        stream::display_size("Physical size: 1080x2400\nOverride size: 720x1600\n"),
        Some((720, 1600))
    );
    assert_eq!(
        stream::display_size("Physical size: 1080x2400"),
        Some((1080, 2400))
    );
    assert_eq!(stream::display_size("error: closed"), None);
    assert_eq!(
        stream::scrcpy_version("scrcpy 3.1 <https://github.com/Genymobile/scrcpy>\n").as_deref(),
        Some("3.1")
    );
    for bad in [
        "scrcpy 3.1;id",
        "scrcpy -v",
        "scrcpy",
        "something 3.1",
        "scrcpy .1",
    ] {
        assert_eq!(stream::scrcpy_version(bad), None, "{bad}");
    }
    let dir = scratch("jar");
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    std::fs::create_dir_all(dir.join("share/scrcpy")).unwrap();
    std::fs::write(dir.join("bin/scrcpy"), "").unwrap();
    assert_eq!(stream::server_jar(&dir.join("bin/scrcpy")), None);
    std::fs::write(dir.join("share/scrcpy/scrcpy-server"), "jar").unwrap();
    assert!(
        stream::server_jar(&dir.join("bin/scrcpy"))
            .is_some_and(|jar| std::fs::read_to_string(jar).unwrap() == "jar")
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// Packets the page does not fetch are dropped past the bound, and the stream starts again at a key frame that
/// carries the config, so memory stays bounded and the page's decoder can restart.
#[tokio::test]
async fn video_packets_are_bounded_and_resume_at_a_key_frame() {
    let stream = stream::Stream::new(u64::MAX, "w-bounded", "v", Mode::Video);
    let config = vec![0, 0, 0, 1, 0x67, 0x42, 0xc0, 0x1e, 0, 0, 0, 1, 0x68];
    stream.put_packet(true, false, 0, config.clone());
    stream.put_packet(false, true, 1, vec![0, 0, 0, 1, 0x65, 1]);
    let first = stream.next(0, Duration::from_millis(10)).await;
    let packets = first["packets"].as_array().unwrap();
    assert_eq!(packets.len(), 1);
    assert_eq!(packets[0]["codec"], "avc1.42c01e");
    assert_eq!(packets[0]["key"], true);
    assert_eq!(first["reset"], false);
    let seq = first["seq"].as_u64().unwrap();
    // A page that stops fetching: far more than the bound arrives.
    for pts in 0..(stream::QUEUE_PACKETS as u64 + 50) {
        stream.put_packet(false, false, pts, vec![0, 0, 0, 1, 0x41, 7]);
    }
    // Frames after the drop wait for a key frame; the key frame brings the config again.
    stream.put_packet(false, true, 900, vec![0, 0, 0, 1, 0x65, 2]);
    stream.put_packet(false, false, 901, vec![0, 0, 0, 1, 0x41, 3]);
    let after = stream.next(seq, Duration::from_millis(10)).await;
    assert_eq!(after["reset"], true);
    let packets = after["packets"].as_array().unwrap();
    assert!(packets.len() <= stream::QUEUE_PACKETS);
    let key = packets
        .iter()
        .position(|packet| packet["pts"] == 900)
        .unwrap();
    assert_eq!(packets[key]["codec"], "avc1.42c01e");
    assert!(packets[..key].iter().all(|packet| packet["key"] == false));
    // A full answer stays within its own bound too: big packets come over several answers.
    let big = stream::Stream::new(u64::MAX - 1, "w-bounded", "v2", Mode::Video);
    for pts in 0..6 {
        big.put_packet(false, pts == 0, pts, vec![0; 1024 * 1024]);
    }
    let one = big.next(0, Duration::from_millis(10)).await;
    assert!(one["packets"].as_array().unwrap().len() < 6);
}

#[cfg(unix)]
#[tokio::test]
async fn a_frame_stream_follows_rotation_and_takes_a_picture_only_after_the_last_was_fetched() {
    let _serial = registry_to_myself().await;
    let dir = scratch("frames");
    let (_server, port) = adb_server().await;
    script(&dir, "adb", FAKE_ADB);
    std::fs::write(dir.join("screen.png"), png(1080, 2400)).unwrap();
    let owner = "w-frames";
    let started = stream::registry()
        .start(owner, "panel", frames_spec(&dir, port, "emulator-5554"))
        .await
        .unwrap();
    assert_eq!(started["mode"], "frames");
    let id = started["stream"].as_u64().unwrap();
    let open = stream::registry().get(id, owner).unwrap();
    let first = open.next(0, Duration::from_secs(5)).await;
    assert_eq!(first["frame"]["width"], 1080);
    assert_eq!(first["frame"]["orientation"], "portrait");
    // Not fetched: the pump takes at most the one picture after it, however long the page waits.
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(
        count(&dir, "screencap") <= 2,
        "{}",
        count(&dir, "screencap")
    );
    // The device turns: the next pictures are landscape.
    std::fs::write(dir.join("screen.png"), png(2400, 1080)).unwrap();
    let mut seq = first["seq"].as_u64().unwrap();
    let mut turned = None;
    for _ in 0..10 {
        let next = open.next(seq, Duration::from_secs(5)).await;
        seq = next["seq"].as_u64().unwrap();
        if next["frame"]["orientation"] == "landscape" {
            turned = Some(next);
            break;
        }
    }
    let turned = turned.expect("the rotation never showed");
    assert_eq!(turned["frame"]["width"], 2400);
    assert_eq!(turned["frame"]["height"], 1080);
    // Another page cannot read or stop it.
    assert!(stream::registry().get(id, "w-other").is_err());
    stream::registry().stop(id, "w-other").await;
    assert!(stream::registry().get(id, owner).is_ok());
    stream::registry().stop(id, owner).await;
    assert!(stream::registry().get(id, owner).is_err());
    let _ = std::fs::remove_dir_all(dir);
}

/// Closing the panel, switching the device, going idle and shutting down each end the picture in flight: its
/// helper's pid is gone when the stop returns.
#[cfg(unix)]
#[tokio::test]
async fn every_end_of_a_stream_kills_its_helper() {
    let _serial = registry_to_myself().await;
    let dir = scratch("ends");
    let (_server, port) = adb_server().await;
    script(&dir, "adb", FAKE_ADB);
    std::fs::write(dir.join("hang"), "").unwrap();
    let owner = "w-ends";
    let pid_file = dir.join("capture.pid");

    // Closing the panel.
    let started = stream::registry()
        .start(owner, "panel", frames_spec(&dir, port, "emulator-5554"))
        .await
        .unwrap();
    let pid = wait_for(&pid_file).await;
    assert!(alive(pid));
    stream::registry()
        .stop(started["stream"].as_u64().unwrap(), owner)
        .await;
    assert!(!alive(pid), "closing the panel left the helper running");

    // Switching the device: the view's stream before is ended first.
    std::fs::remove_file(&pid_file).unwrap();
    let first = stream::registry()
        .start(owner, "panel", frames_spec(&dir, port, "emulator-5554"))
        .await
        .unwrap();
    let pid = wait_for(&pid_file).await;
    std::fs::remove_file(&pid_file).unwrap();
    let second = stream::registry()
        .start(owner, "panel", frames_spec(&dir, port, "emulator-5556"))
        .await
        .unwrap();
    assert!(!alive(pid), "switching devices left the helper running");
    assert!(
        stream::registry()
            .get(first["stream"].as_u64().unwrap(), owner)
            .is_err()
    );
    assert_eq!(stream::registry().count_for(owner), 1);
    let pid = wait_for(&pid_file).await;

    // The core shutting down.
    stream::registry().stop_all().await;
    assert!(!alive(pid), "shutting down left the helper running");
    assert!(
        stream::registry()
            .get(second["stream"].as_u64().unwrap(), owner)
            .is_err()
    );

    // A page that stops asking (a closed tab, a lost link).
    std::fs::remove_file(&pid_file).unwrap();
    let idle = stream::registry()
        .start(
            owner,
            "panel",
            Spec {
                idle: Duration::from_millis(200),
                ..frames_spec(&dir, port, "emulator-5554")
            },
        )
        .await
        .unwrap();
    let pid = wait_for(&pid_file).await;
    let id = idle["stream"].as_u64().unwrap();
    for _ in 0..100 {
        if stream::registry().get(id, owner).is_err() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(stream::registry().get(id, owner).is_err());
    // `stop` reaped it before the stream left the registry's list... give the idle stop its last step.
    for _ in 0..100 {
        if !alive(pid) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(!alive(pid), "an idle stream left the helper running");
    let _ = std::fs::remove_dir_all(dir);
}

/// A device that goes away ends its stream after a few failed pictures; the page hears why.
#[cfg(unix)]
#[tokio::test]
async fn a_device_that_disconnects_ends_its_stream() {
    let _serial = registry_to_myself().await;
    let dir = scratch("gone");
    let (_server, port) = adb_server().await;
    script(&dir, "adb", FAKE_ADB);
    std::fs::write(dir.join("fail"), "").unwrap();
    let owner = "w-gone";
    let started = stream::registry()
        .start(owner, "panel", frames_spec(&dir, port, "emulator-5554"))
        .await
        .unwrap();
    let id = started["stream"].as_u64().unwrap();
    let open = stream::registry().get(id, owner).unwrap();
    let mut ended = None;
    for _ in 0..10 {
        let next = open.next(0, Duration::from_secs(5)).await;
        if next.get("ended").is_some() {
            ended = Some(next);
            break;
        }
        assert!(next["error"].as_str().unwrap().contains("not found"));
    }
    let ended = ended.expect("the stream never ended");
    assert_eq!(ended["ended"]["code"], "emulator_device_gone");
    assert!(stream::registry().get(id, owner).is_err());
    let _ = std::fs::remove_dir_all(dir);
}

/// The fake scrcpy on PATH and its server file where Homebrew puts it.
#[cfg(unix)]
fn fake_scrcpy(dir: &Path) {
    script(
        dir,
        "scrcpy",
        "echo 'scrcpy 3.1 <https://github.com/Genymobile/scrcpy>'\n",
    );
    let share = dir.join("../share/scrcpy");
    std::fs::create_dir_all(&share).unwrap();
    std::fs::write(share.join("scrcpy-server"), "jar").unwrap();
}

#[cfg(unix)]
fn video_spec(dir: &Path, port: u16) -> Spec {
    Spec {
        video: true,
        ..frames_spec(dir, port, "emulator-5554")
    }
}

/// scrcpy's server, as the device's socket: the byte that says it listens, the codec meta, then `packets`.
#[cfg(unix)]
async fn serve_video(listener: tokio::net::TcpListener, packets: Vec<(u64, Vec<u8>)>) {
    use tokio::io::AsyncWriteExt as _;
    let (mut socket, _) = listener.accept().await.unwrap();
    socket.write_all(&[0]).await.unwrap();
    let mut meta = b"h264".to_vec();
    meta.extend_from_slice(&576u32.to_be_bytes());
    meta.extend_from_slice(&1280u32.to_be_bytes());
    socket.write_all(&meta).await.unwrap();
    for (flags, data) in packets {
        let mut header = flags.to_be_bytes().to_vec();
        header.extend_from_slice(&(data.len() as u32).to_be_bytes());
        socket.write_all(&header).await.unwrap();
        socket.write_all(&data).await.unwrap();
    }
    // Hold the socket open until the stream closes it.
    let mut rest = Vec::new();
    let _ = tokio::io::AsyncReadExt::read_to_end(&mut socket, &mut rest).await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_video_stream_relays_scrcpy_and_ends_its_server_and_forward() {
    let _serial = registry_to_myself().await;
    let root = scratch("video");
    let dir = root.join("bin");
    std::fs::create_dir_all(&dir).unwrap();
    let (_server, port) = adb_server().await;
    script(&dir, "adb", FAKE_ADB);
    fake_scrcpy(&dir);
    let device_socket = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    std::fs::write(
        dir.join("port"),
        device_socket.local_addr().unwrap().port().to_string(),
    )
    .unwrap();
    let config = vec![0, 0, 0, 1, 0x67, 0x64, 0x00, 0x28, 0, 0, 0, 1, 0x68];
    let serving = tokio::spawn(serve_video(
        device_socket,
        vec![
            (1 << 63, config.clone()),
            ((1 << 62) | 5, vec![0, 0, 0, 1, 0x65, 9]),
            (6, vec![0, 0, 0, 1, 0x41, 8]),
        ],
    ));
    let owner = "w-video";
    let started = stream::registry()
        .start(owner, "panel", video_spec(&dir, port))
        .await
        .unwrap();
    assert_eq!(started["mode"], "video", "{started}");
    assert_eq!(started["display"], json!({"width": 1080, "height": 2400}));
    let id = started["stream"].as_u64().unwrap();
    let open = stream::registry().get(id, owner).unwrap();
    let mut packets = Vec::new();
    let mut seq = 0;
    while packets.len() < 2 {
        let next = open.next(seq, Duration::from_secs(5)).await;
        seq = next["seq"].as_u64().unwrap();
        packets.extend(next["packets"].as_array().cloned().unwrap_or_default());
    }
    assert_eq!(packets[0]["codec"], "avc1.640028");
    assert_eq!(packets[0]["key"], true);
    assert_eq!(packets[0]["pts"], 5);
    let data = base64::engine::general_purpose::STANDARD
        .decode(packets[0]["data"].as_str().unwrap())
        .unwrap();
    assert!(
        data.starts_with(&config),
        "the key frame carries the config"
    );
    assert_eq!(packets[1]["key"], false);
    assert!(packets[1].get("codec").is_none());
    // The server's adb shell runs beside the stream, which reads the device socket without waiting for it: its log
    // line is in once its pid file is (the fake adb writes the line first).
    let server_pid = wait_for(&dir.join("server.pid")).await;
    // The server ran through adb with fixed words only, under Momo's own file name.
    let log = std::fs::read_to_string(dir.join("adb.log")).unwrap();
    assert!(log.contains("push"), "{log}");
    assert!(log.contains("/data/local/tmp/momo-scrcpy-server.jar"));
    assert!(log.contains("com.genymobile.scrcpy.Server 3.1 scid="));
    assert!(log.contains("control=false"));
    assert!(alive(server_pid));
    assert_eq!(open.helper_pid(), Some(server_pid as u32));
    stream::registry().stop(id, owner).await;
    assert!(
        !alive(server_pid),
        "the stream's end left scrcpy's adb shell running"
    );
    let log = std::fs::read_to_string(dir.join("adb.log")).unwrap();
    assert!(log.contains("forward --remove tcp:"), "{log}");
    let _ = serving.await;
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(unix)]
#[tokio::test]
async fn a_video_stream_ends_when_the_device_ends_its_server() {
    let _serial = registry_to_myself().await;
    let root = scratch("video-gone");
    let dir = root.join("bin");
    std::fs::create_dir_all(&dir).unwrap();
    let (_server, port) = adb_server().await;
    script(&dir, "adb", FAKE_ADB);
    fake_scrcpy(&dir);
    std::fs::write(dir.join("server_life"), "1").unwrap();
    let device_socket = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    std::fs::write(
        dir.join("port"),
        device_socket.local_addr().unwrap().port().to_string(),
    )
    .unwrap();
    let serving = tokio::spawn(serve_video(device_socket, Vec::new()));
    let owner = "w-video-gone";
    let started = stream::registry()
        .start(owner, "panel", video_spec(&dir, port))
        .await
        .unwrap();
    assert_eq!(started["mode"], "video", "{started}");
    let id = started["stream"].as_u64().unwrap();
    let open = stream::registry().get(id, owner).unwrap();
    let mut ended = None;
    for _ in 0..5 {
        let next = open.next(0, Duration::from_secs(5)).await;
        if next.get("ended").is_some() {
            ended = Some(next);
            break;
        }
    }
    assert_eq!(
        ended.expect("never ended")["ended"]["code"],
        "emulator_stream_ended"
    );
    assert!(stream::registry().get(id, owner).is_err());
    let log = std::fs::read_to_string(dir.join("adb.log")).unwrap();
    assert!(log.contains("forward --remove tcp:"), "{log}");
    serving.abort();
    let _ = std::fs::remove_dir_all(root);
}

/// Without scrcpy (or with `prefer: "frames"`) an Android device streams pictures, and the answer says why.
#[cfg(unix)]
#[tokio::test]
async fn without_scrcpy_a_stream_falls_back_to_pictures() {
    let _serial = registry_to_myself().await;
    let dir = scratch("no-scrcpy");
    let (_server, port) = adb_server().await;
    script(&dir, "adb", FAKE_ADB);
    std::fs::write(dir.join("screen.png"), png(720, 1280)).unwrap();
    let owner = "w-no-scrcpy";
    let started = stream::registry()
        .start(owner, "panel", video_spec(&dir, port))
        .await
        .unwrap();
    assert_eq!(started["mode"], "frames");
    assert_eq!(started["fallback"]["code"], "scrcpy_missing");
    let id = started["stream"].as_u64().unwrap();
    let first = stream::registry()
        .get(id, owner)
        .unwrap()
        .next(0, Duration::from_secs(5))
        .await;
    assert_eq!(first["frame"]["height"], 1280);
    assert_eq!(
        count(&dir, " push "),
        0,
        "nothing was pushed without scrcpy"
    );
    stream::registry().stop(id, owner).await;
    let _ = std::fs::remove_dir_all(dir);
}

/// Streams with a picture hanging in flight: each holds one helper (its pid, beside its id) until it stops.
#[cfg(unix)]
async fn hanging_streams(dir: &Path, port: u16, owner: &str, views: &[&str]) -> Vec<(u64, i32)> {
    let mut streams = Vec::new();
    for view in views {
        let before = captures(dir).len();
        let started = stream::registry()
            .start(owner, view, frames_spec(dir, port, "emulator-5554"))
            .await
            .unwrap();
        let mut pid = None;
        for _ in 0..200 {
            pid = captures(dir).get(before).copied();
            if pid.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        streams.push((
            started["stream"].as_u64().unwrap(),
            pid.expect("no picture started"),
        ));
    }
    streams
}

#[cfg(unix)]
fn captures(dir: &Path) -> Vec<i32> {
    std::fs::read_to_string(dir.join("captures.log"))
        .unwrap_or_default()
        .lines()
        .filter_map(|line| line.trim().parse().ok())
        .collect()
}

/// A page (a paired phone with only `workspace` among them) that opens view after view keeps at most
/// `MAX_STREAMS_PER_OWNER` streams: its oldest is ended, helper and all, for the newest.
#[cfg(unix)]
#[tokio::test]
async fn one_page_keeps_at_most_four_streams() {
    let _serial = registry_to_myself().await;
    let dir = scratch("owner-cap");
    let (_server, port) = adb_server().await;
    script(&dir, "adb", FAKE_ADB);
    std::fs::write(dir.join("hang"), "").unwrap();
    let owner = "w-owner-cap";
    let views: Vec<String> = (0..stream::MAX_STREAMS_PER_OWNER + 2)
        .map(|n| format!("v{n}"))
        .collect();
    let views: Vec<&str> = views.iter().map(String::as_str).collect();
    let streams = hanging_streams(&dir, port, owner, &views).await;
    assert_eq!(
        stream::registry().count_for(owner),
        stream::MAX_STREAMS_PER_OWNER
    );
    // The oldest two were ended for the newest, their helpers with them; the newest four run.
    for (at, (id, pid)) in streams.iter().enumerate() {
        let kept = at >= streams.len() - stream::MAX_STREAMS_PER_OWNER;
        assert_eq!(
            stream::registry().get(*id, owner).is_ok(),
            kept,
            "stream {at}"
        );
        assert_eq!(alive(*pid), kept, "stream {at}'s helper");
    }
    stream::registry().stop_all().await;
    assert!(streams.iter().all(|(_, pid)| !alive(*pid)));
    let _ = std::fs::remove_dir_all(dir);
}

/// However many pages ask, at most `MAX_STREAMS_TOTAL` streams run: past that a start is refused, with nothing left
/// running for it.
#[cfg(unix)]
#[tokio::test]
async fn at_most_sixteen_streams_run_at_once() {
    let _serial = registry_to_myself().await;
    let dir = scratch("total-cap");
    let (_server, port) = adb_server().await;
    script(&dir, "adb", FAKE_ADB);
    std::fs::write(dir.join("hang"), "").unwrap();
    let pages = stream::MAX_STREAMS_TOTAL / stream::MAX_STREAMS_PER_OWNER;
    for page in 0..pages {
        let owner = format!("w-total-{page}");
        hanging_streams(
            &dir,
            port,
            &owner,
            &["a", "b", "c", "d"][..stream::MAX_STREAMS_PER_OWNER],
        )
        .await;
    }
    let running = captures(&dir);
    let refused = stream::registry()
        .start(
            "w-total-late",
            "a",
            frames_spec(&dir, port, "emulator-5554"),
        )
        .await
        .unwrap_err();
    assert_eq!(refused.code, "emulator_stream_limit");
    assert_eq!(stream::registry().count_for("w-total-late"), 0);
    // A page already streaming may still switch its view's device: that ends its stream before the new one.
    let switched = stream::registry()
        .start("w-total-0", "a", frames_spec(&dir, port, "emulator-5556"))
        .await;
    assert!(switched.is_ok(), "{switched:?}");
    stream::registry().stop_all().await;
    assert!(running.iter().all(|pid| !alive(*pid)));
    let _ = std::fs::remove_dir_all(dir);
}

/// Two starts for one view that overlap: the older one, whose device took longer to answer, finishes last but
/// neither replaces nor ends the newer one; it is ended itself.
#[cfg(unix)]
#[tokio::test]
async fn an_older_start_that_finishes_last_leaves_the_newer_stream() {
    let _serial = registry_to_myself().await;
    let root = scratch("race");
    let dir = root.join("bin");
    std::fs::create_dir_all(&dir).unwrap();
    let (_server, port) = adb_server().await;
    script(&dir, "adb", FAKE_ADB);
    std::fs::write(dir.join("screen.png"), png(720, 1280)).unwrap();
    // A slow scrcpy (and no server file): the video start answers late, as pictures.
    script(
        &dir,
        "scrcpy",
        "sleep 1\necho 'scrcpy 3.1 <https://github.com/Genymobile/scrcpy>'\n",
    );
    let owner = "w-race";
    let older = tokio::spawn(stream::registry().start(owner, "panel", video_spec(&dir, port)));
    tokio::time::sleep(Duration::from_millis(300)).await;
    let newer = stream::registry()
        .start(owner, "panel", frames_spec(&dir, port, "emulator-5556"))
        .await
        .unwrap();
    let newer = newer["stream"].as_u64().unwrap();
    let older = older.await.unwrap();
    assert_eq!(older.unwrap_err().code, "emulator_stream_stopped");
    assert!(
        stream::registry().get(newer, owner).is_ok(),
        "the newer stream was ended"
    );
    assert_eq!(stream::registry().count_for(owner), 1);
    stream::registry().stop(newer, owner).await;
    let _ = std::fs::remove_dir_all(root);
}

/// Two runs of Korean with a space between are two pastes: the second waits for the device to have read the first.
#[cfg(unix)]
#[tokio::test]
async fn each_paste_settles_before_the_next_takes_the_pasteboard() {
    let dir = scratch("sim-pastes");
    let helper = fake_keyboard(&dir);
    let ops = sim_input::plan_text("안녕 세상").unwrap();
    assert_eq!(
        ops,
        vec![
            Op::Paste("안녕".into()),
            Op::Key {
                usage: 0x2c,
                modifiers: 0
            },
            Op::Paste("세상".into()),
        ]
    );
    let started = std::time::Instant::now();
    sim_input::send_within(&tools(&dir, 1), &helper, UDID, &ops, SHORT_WAITS)
        .await
        .unwrap();
    // One settle between the pastes, one before the put-back.
    assert!(started.elapsed() >= SHORT_WAITS.paste_settle * 2);
    assert_eq!(
        std::fs::read_to_string(dir.join("pasteboard.log")).unwrap(),
        "안녕|\n세상|\nheld before|\n"
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// The helper lives only in Momo's own folder, made for this user alone; a link or a loose file at its name is
/// refused, never run.
#[cfg(unix)]
#[test]
fn the_simulator_keyboard_runs_only_from_momos_own_folder() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    assert_eq!(
        sim_input::helper_dir(None).unwrap_err().code,
        "emulator_unsupported"
    );
    let user_data = scratch("helper-dir");
    let dir = sim_input::helper_dir(Some(&user_data)).unwrap();
    assert_eq!(dir, user_data.join("emulator"));
    let mode = std::fs::metadata(&dir).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700, "{mode:o}");
    // Loose bits on its own folder are taken back.
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    sim_input::helper_dir(Some(&user_data)).unwrap();
    let mode = std::fs::metadata(&dir).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700, "{mode:o}");

    let binary = dir.join("sim-keyboard-test");
    assert!(!sim_input::built(&binary).unwrap());
    std::fs::write(&binary, "").unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(sim_input::built(&binary).unwrap());
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o777)).unwrap();
    assert!(
        sim_input::built(&binary).is_err(),
        "a file anyone may change"
    );
    std::fs::remove_file(&binary).unwrap();
    let elsewhere = user_data.join("elsewhere");
    std::fs::write(&elsewhere, "").unwrap();
    symlink(&elsewhere, &binary).unwrap();
    assert!(sim_input::built(&binary).is_err(), "a link");

    // A link where its folder goes.
    let linked = scratch("helper-dir-link");
    std::fs::create_dir_all(linked.join("real")).unwrap();
    symlink(linked.join("real"), linked.join("emulator")).unwrap();
    assert!(sim_input::helper_dir(Some(&linked)).is_err());
    let _ = std::fs::remove_dir_all(user_data);
    let _ = std::fs::remove_dir_all(linked);
}
