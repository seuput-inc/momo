//! Text and keys into one booted iOS Simulator (Orca's simulator text input), by its UDID, without its window in
//! front and without touching this computer's own keyboard or clipboard.
//!
//! `simctl` has no keyboard, so a small helper sends HID keyboard events to the device the way Simulator.app does
//! (CoreSimulator's device set, SimulatorKit's `SimDeviceLegacyHIDClient` and `IndigoHIDMessageForKeyboardArbitrary`,
//! the private API Xcode's own tools and idb use). Its Swift source is below; it is compiled once per source with the
//! Xcode the Simulators come from (`xcrun swiftc`) into `<userData>/emulator/`, and runs once per request: started
//! with the UDID, it reads `key <usage> <modifiers>` lines, answers `ok` or `err …` to each, and ends with its stdin.
//!
//! - Printable ASCII, newlines (Return) and tabs are keys on a US layout: nothing goes through a pasteboard.
//! - Any other character (Korean, Japanese, emoji, accents) is a paste: the run goes onto the **Simulator's**
//!   pasteboard (`simctl pbcopy <udid>`) and ⌘V pastes it, after which the pasteboard gets back what it held
//!   (`simctl pbpaste` before), so typed text does not stay there. The Mac's own clipboard is never read or written.
//! - A request holds `INPUT_LOCK`, so two requests' keys and pasteboards never interleave.
//!
//! Text is at most `TEXT_CHARS` characters; control characters other than newline and tab are refused, as is
//! anything on a computer that is not a Mac (no Simulators there).

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;

use super::{Run, TEXT_MAX, Tools, end_child, failed, invalid, run};
use crate::server::Fault;

/// Characters one request types, at most.
pub(super) const TEXT_CHARS: usize = 4000;
/// How long the device gets to paste before its pasteboard is put back.
pub(super) const PASTE_SETTLE: Duration = Duration::from_millis(400);
/// One key's answer from the helper, at most.
const KEY_WAIT: Duration = Duration::from_secs(5);
/// How long a helper whose stdin closed has to end before it is killed.
const FINISH_WAIT: Duration = Duration::from_secs(1);

/// How long a request waits on the helper and the device: `WAITS`, shorter only in a test.
#[derive(Clone, Copy)]
pub(super) struct Waits {
    pub key: Duration,
    pub finish: Duration,
    pub paste_settle: Duration,
}

pub(super) const WAITS: Waits = Waits {
    key: KEY_WAIT,
    finish: FINISH_WAIT,
    paste_settle: PASTE_SETTLE,
};

const SHIFT: u8 = 1;
const COMMAND: u8 = 2;
/// HID usage of `V` (⌘V pastes).
const USAGE_V: u8 = 0x19;

/// One step of a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Op {
    /// A HID keyboard usage (page 7) and its modifiers (`SHIFT`, `COMMAND`).
    Key { usage: u8, modifiers: u8 },
    /// Text pasted through the Simulator's pasteboard.
    Paste(String),
}

/// Printable ASCII on a US keyboard: its usage and whether it takes Shift.
fn ascii_key(c: char) -> Option<(u8, bool)> {
    Some(match c {
        'a'..='z' => (0x04 + (c as u8 - b'a'), false),
        'A'..='Z' => (0x04 + (c as u8 - b'A'), true),
        '1'..='9' => (0x1e + (c as u8 - b'1'), false),
        '0' => (0x27, false),
        '\n' => (0x28, false),
        '\t' => (0x2b, false),
        ' ' => (0x2c, false),
        '!' => (0x1e, true),
        '@' => (0x1f, true),
        '#' => (0x20, true),
        '$' => (0x21, true),
        '%' => (0x22, true),
        '^' => (0x23, true),
        '&' => (0x24, true),
        '*' => (0x25, true),
        '(' => (0x26, true),
        ')' => (0x27, true),
        '-' => (0x2d, false),
        '_' => (0x2d, true),
        '=' => (0x2e, false),
        '+' => (0x2e, true),
        '[' => (0x2f, false),
        '{' => (0x2f, true),
        ']' => (0x30, false),
        '}' => (0x30, true),
        '\\' => (0x31, false),
        '|' => (0x31, true),
        ';' => (0x33, false),
        ':' => (0x33, true),
        '\'' => (0x34, false),
        '"' => (0x34, true),
        '`' => (0x35, false),
        '~' => (0x35, true),
        ',' => (0x36, false),
        '<' => (0x36, true),
        '.' => (0x37, false),
        '>' => (0x37, true),
        '/' => (0x38, false),
        '?' => (0x38, true),
        _ => return None,
    })
}

/// The steps that type `text`: keys for ASCII, newline and tab; one paste per run of anything else. CRLF and CR are
/// newlines.
pub(super) fn plan_text(text: &str) -> Result<Vec<Op>, Fault> {
    if text.is_empty() {
        return Err(invalid("No text to type"));
    }
    if text.chars().count() > TEXT_CHARS {
        return Err(invalid(format!("At most {TEXT_CHARS} characters at once")));
    }
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut ops = Vec::new();
    let mut paste = String::new();
    for c in text.chars() {
        if let Some((usage, shift)) = ascii_key(c) {
            if !paste.is_empty() {
                ops.push(Op::Paste(std::mem::take(&mut paste)));
            }
            ops.push(Op::Key {
                usage,
                modifiers: if shift { SHIFT } else { 0 },
            });
        } else if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}' | '\u{feff}') {
            return Err(invalid("The text holds a control character"));
        } else {
            paste.push(c);
        }
    }
    if !paste.is_empty() {
        ops.push(Op::Paste(paste));
    }
    Ok(ops)
}

/// The editing keys a Simulator's text field takes.
pub(super) fn named_key(key: &str) -> Result<Op, Fault> {
    let usage = match key {
        "enter" => 0x28,
        "escape" => 0x29,
        "backspace" => 0x2a,
        "tab" => 0x2b,
        "delete" => 0x4c,
        "right" => 0x4f,
        "left" => 0x50,
        "down" => 0x51,
        "up" => 0x52,
        _ => return Err(invalid("Unknown key")),
    };
    Ok(Op::Key {
        usage,
        modifiers: 0,
    })
}

/// One request at a time, on every Simulator: a paste's pasteboard is the device's until it is put back.
static INPUT_LOCK: Mutex<()> = Mutex::const_new(());

/// Types `ops` into Simulator `udid` (already checked by `device_id`).
pub(super) async fn send(
    tools: &Tools,
    user_data: Option<&Path>,
    udid: &str,
    ops: &[Op],
) -> Result<(), Fault> {
    if !cfg!(target_os = "macos") {
        return Err(Fault::new(
            "emulator_unsupported",
            "Typing into a Simulator needs a Mac",
        ));
    }
    let _one = INPUT_LOCK.lock().await;
    let helper = Helper::prepare(tools, user_data).await?;
    send_with(tools, &helper, udid, ops).await
}

/// `send` with the helper ready (a test's stand-in).
pub(super) async fn send_with(
    tools: &Tools,
    helper: &Helper,
    udid: &str,
    ops: &[Op],
) -> Result<(), Fault> {
    send_within(tools, helper, udid, ops, WAITS).await
}

/// `send_with` under `waits`.
pub(super) async fn send_within(
    tools: &Tools,
    helper: &Helper,
    udid: &str,
    ops: &[Op],
    waits: Waits,
) -> Result<(), Fault> {
    let mut keyboard = helper.start(tools, udid, waits).await?;
    let pastes = ops.iter().any(|op| matches!(op, Op::Paste(_)));
    // What the device's pasteboard held, to put back; none when it could not be read (then it is emptied, so the
    // typed text does not stay).
    let held = if pastes {
        run("xcrun", &["simctl", "pbpaste", udid], &tools.path, TEXT_MAX)
            .await
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let typed = async {
        let mut pasted = false;
        for op in ops {
            match op {
                Op::Key { usage, modifiers } => keyboard.key(*usage, *modifiers).await?,
                Op::Paste(text) => {
                    // The device reads its pasteboard after ⌘V's answer: the next run waits as the put-back does
                    // ("안녕 세상" is two pastes, and the second must not land on the first's pasteboard).
                    if pasted {
                        tokio::time::sleep(waits.paste_settle).await;
                    }
                    pasted = true;
                    Run {
                        input: Some(text.as_bytes()),
                        ..Run::new("xcrun", &["simctl", "pbcopy", udid], &tools.path, TEXT_MAX)
                    }
                    .output(None)
                    .await?;
                    keyboard.key(USAGE_V, COMMAND).await?;
                }
            }
        }
        Ok::<(), Fault>(())
    }
    .await;
    keyboard.finish().await;
    if pastes {
        tokio::time::sleep(waits.paste_settle).await;
        let _ = Run {
            input: Some(&held),
            ..Run::new("xcrun", &["simctl", "pbcopy", udid], &tools.path, TEXT_MAX)
        }
        .output(None)
        .await;
    }
    typed
}

/// The compiled helper and what it needs: the Xcode folder and its SimulatorKit.
pub(super) struct Helper {
    pub binary: PathBuf,
    pub developer_dir: String,
    pub simulator_kit: String,
}

/// One compile at a time.
static COMPILE_LOCK: Mutex<()> = Mutex::const_new(());

impl Helper {
    async fn prepare(tools: &Tools, user_data: Option<&Path>) -> Result<Helper, Fault> {
        // Only Momo's own folder holds a helper it runs, never a shared temporary one.
        let dir = helper_dir(user_data)?;
        let developer_dir = run("xcode-select", &["-p"], &tools.path, TEXT_MAX)
            .await
            .map_err(|_| {
                Fault::new(
                    "emulator_missing",
                    "Xcode is needed to type into a Simulator",
                )
            })?;
        let developer_dir = String::from_utf8_lossy(&developer_dir).trim().to_owned();
        let developer = Path::new(&developer_dir);
        let simulator_kit = [
            developer.join("../SharedFrameworks/SimulatorKit.framework/SimulatorKit"),
            developer.join("Library/PrivateFrameworks/SimulatorKit.framework/SimulatorKit"),
        ]
        .into_iter()
        .find(|candidate| candidate.exists())
        .and_then(|found| found.to_str().map(str::to_owned))
        .ok_or_else(|| {
            Fault::new(
                "emulator_missing",
                "This Xcode has no Simulator keyboard (SimulatorKit)",
            )
        })?;
        let binary = compile(tools, &dir).await?;
        Ok(Helper {
            binary,
            developer_dir,
            simulator_kit,
        })
    }

    async fn start(&self, tools: &Tools, udid: &str, waits: Waits) -> Result<Keyboard, Fault> {
        let mut child = Command::new(&self.binary)
            .args([udid, &self.developer_dir, &self.simulator_kit])
            .env("PATH", super::search_path(&tools.path))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| failed(error.to_string()))?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().map(BufReader::new);
        let (Some(stdin), Some(stdout)) = (stdin, stdout) else {
            end_child(&mut child).await;
            return Err(failed("The Simulator keyboard did not start"));
        };
        let mut keyboard = Keyboard {
            child,
            stdin: Some(stdin),
            stdout,
            waits,
        };
        match keyboard.answer(Duration::from_secs(15)).await {
            Ok(said) if said == "ready" => Ok(keyboard),
            Ok(said) => {
                keyboard.finish().await;
                Err(failed(
                    said.strip_prefix("err ").unwrap_or(&said).to_owned(),
                ))
            }
            Err(fault) => {
                keyboard.finish().await;
                Err(fault)
            }
        }
    }
}

/// `<userData>/emulator`, made for this user alone (`0o700`): refused when there is no user data folder, or when it is
/// a link or another user's.
pub(super) fn helper_dir(user_data: Option<&Path>) -> Result<PathBuf, Fault> {
    let user_data = user_data.ok_or_else(|| {
        Fault::new(
            "emulator_unsupported",
            "The Simulator keyboard needs Momo's own data folder",
        )
    })?;
    let dir = user_data.join("emulator");
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder
        .create(&dir)
        .map_err(|error| failed(error.to_string()))?;
    let meta = std::fs::symlink_metadata(&dir).map_err(|error| failed(error.to_string()))?;
    if !meta.file_type().is_dir() {
        return Err(not_own("folder"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if meta.uid() != own_uid() {
            return Err(not_own("folder"));
        }
        if meta.mode() & 0o077 != 0 {
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))
                .map_err(|error| failed(error.to_string()))?;
        }
    }
    Ok(dir)
}

/// Whether the compiled helper is there to run: a plain file of this user's that nobody else may change. Anything
/// else at its name (a link, another user's file) is refused, never run.
pub(super) fn built(binary: &Path) -> Result<bool, Fault> {
    let meta = match std::fs::symlink_metadata(binary) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(failed(error.to_string())),
    };
    if !meta.file_type().is_file() {
        return Err(not_own("file"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.uid() != own_uid() || meta.mode() & 0o022 != 0 {
            return Err(not_own("file"));
        }
    }
    Ok(true)
}

fn not_own(what: &str) -> Fault {
    failed(format!("The Simulator keyboard's {what} is not Momo's own"))
}

#[cfg(unix)]
fn own_uid() -> u32 {
    // SAFETY: geteuid has no preconditions and cannot fail.
    #[allow(unsafe_code)]
    unsafe {
        libc::geteuid()
    }
}

/// Compiles the helper into `dir` (`helper_dir`) once per source (named by its hash): a person's later Xcode keeps
/// the file.
async fn compile(tools: &Tools, dir: &Path) -> Result<PathBuf, Fault> {
    let hash = &crate::sha256_hex(SWIFT_SOURCE.as_bytes())[..16];
    let name = format!("sim-keyboard-{hash}");
    let binary = dir.join(&name);
    if built(&binary)? {
        return Ok(binary);
    }
    let _one = COMPILE_LOCK.lock().await;
    if built(&binary)? {
        return Ok(binary);
    }
    let work = tempfile::Builder::new()
        .prefix("sim-keyboard-build-")
        .tempdir_in(dir)
        .map_err(|error| failed(error.to_string()))?;
    let source = work.path().join("main.swift");
    let built = work.path().join(&name);
    std::fs::write(&source, SWIFT_SOURCE).map_err(|error| failed(error.to_string()))?;
    let (Some(source_arg), Some(built_arg)) = (source.to_str(), built.to_str()) else {
        return Err(failed(
            "The Simulator keyboard's folder has an unusable path",
        ));
    };
    Run {
        wait: Duration::from_secs(240),
        ..Run::new(
            "xcrun",
            &[
                "swiftc",
                "-swift-version",
                "5",
                "-O",
                "-o",
                built_arg,
                source_arg,
            ],
            &tools.path,
            TEXT_MAX,
        )
    }
    .output(None)
    .await
    .map_err(|fault| {
        Fault::new(
            "emulator_missing",
            format!(
                "The Simulator keyboard could not be built: {}",
                fault.message
            ),
        )
    })?;
    std::fs::rename(&built, &binary).map_err(|error| failed(error.to_string()))?;
    Ok(binary)
}

/// A running helper.
pub(super) struct Keyboard {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    waits: Waits,
}

impl Keyboard {
    async fn answer(&mut self, wait: Duration) -> Result<String, Fault> {
        let mut line = String::new();
        let read = tokio::time::timeout(wait, async {
            let mut limited = (&mut self.stdout).take(4096);
            limited.read_line(&mut line).await
        })
        .await
        .map_err(|_| failed("The Simulator keyboard did not answer"))?
        .map_err(|error| failed(error.to_string()))?;
        if read == 0 {
            return Err(failed("The Simulator keyboard ended"));
        }
        Ok(line.trim().to_owned())
    }

    async fn key(&mut self, usage: u8, modifiers: u8) -> Result<(), Fault> {
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| failed("The Simulator keyboard ended"))?;
        stdin
            .write_all(format!("key {usage} {modifiers}\n").as_bytes())
            .await
            .map_err(|error| failed(error.to_string()))?;
        stdin
            .flush()
            .await
            .map_err(|error| failed(error.to_string()))?;
        let said = self.answer(self.waits.key).await?;
        match said.strip_prefix("err ") {
            None if said == "ok" => Ok(()),
            Some(message) => Err(failed(message.to_owned())),
            None => Err(failed("The Simulator keyboard answered something else")),
        }
    }

    /// Closes its stdin (it ends), and kills and reaps it if it has not ended within `waits.finish` (a second).
    async fn finish(mut self) {
        self.stdin.take();
        if tokio::time::timeout(self.waits.finish, self.child.wait())
            .await
            .is_err()
        {
            end_child(&mut self.child).await;
        }
    }
}

/// The helper: `<helper> <udid> <developer dir> <SimulatorKit binary>`.
pub(super) const SWIFT_SOURCE: &str = r#"// Momo's Simulator keyboard: HID keyboard events into one booted Simulator, by UDID (see emulator/sim_input.rs).
import Foundation

setvbuf(stdout, nil, _IOLBF, 0)

func say(_ line: String) {
    print(line)
    fflush(stdout)
}

func fail(_ message: String) -> Never {
    say("err " + message)
    exit(1)
}

let arguments = CommandLine.arguments
if arguments.count != 4 { fail("usage: <udid> <developer dir> <SimulatorKit>") }
let udid = arguments[1].uppercased()

if dlopen("/Library/Developer/PrivateFrameworks/CoreSimulator.framework/CoreSimulator", RTLD_NOW) == nil {
    fail("CoreSimulator could not be loaded")
}
guard let kit = dlopen(arguments[3], RTLD_NOW) else { fail("SimulatorKit could not be loaded") }
guard let keyboardSymbol = dlsym(kit, "IndigoHIDMessageForKeyboardArbitrary") else {
    fail("This Xcode has no keyboard messages")
}
typealias KeyboardMessage = @convention(c) (UInt32, UInt32) -> UnsafeMutableRawPointer?
let keyboardMessage = unsafeBitCast(keyboardSymbol, to: KeyboardMessage.self)

func classImp(_ cls: AnyClass, _ name: String) -> IMP? {
    class_getClassMethod(cls, NSSelectorFromString(name)).map(method_getImplementation)
}

func instanceImp(_ object: AnyObject, _ name: String) -> IMP? {
    guard let cls = object_getClass(object) else { return nil }
    return class_getInstanceMethod(cls, NSSelectorFromString(name)).map(method_getImplementation)
}

typealias ContextFn = @convention(c) (AnyClass, Selector, NSString, UnsafeMutableRawPointer?) -> Unmanaged<AnyObject>?
typealias DeviceSetFn = @convention(c) (AnyObject, Selector, UnsafeMutableRawPointer?) -> Unmanaged<AnyObject>?
typealias AllocFn = @convention(c) (AnyClass, Selector) -> Unmanaged<AnyObject>?
typealias InitFn = @convention(c) (AnyObject, Selector, AnyObject, UnsafeMutableRawPointer?) -> Unmanaged<AnyObject>?
typealias SendFn = @convention(c) (AnyObject, Selector, UnsafeMutableRawPointer, ObjCBool, DispatchQueue,
    @convention(block) (NSError?) -> Void) -> Void

let contextName = "sharedServiceContextForDeveloperDir:error:"
guard let contextClass = NSClassFromString("SimServiceContext"), let contextImp = classImp(contextClass, contextName),
    let context = unsafeBitCast(contextImp, to: ContextFn.self)(
        contextClass, NSSelectorFromString(contextName), arguments[2] as NSString, nil)?.takeUnretainedValue()
else { fail("The Simulator service could not be reached") }

let setName = "defaultDeviceSetWithError:"
guard let setImp = instanceImp(context, setName),
    let deviceSet = unsafeBitCast(setImp, to: DeviceSetFn.self)(context, NSSelectorFromString(setName), nil)?
        .takeUnretainedValue() as? NSObject
else { fail("The Simulators could not be listed") }

let devices = (deviceSet.value(forKey: "devices") as? [NSObject]) ?? []
guard let device = devices.first(where: { ($0.value(forKey: "UDID") as? NSUUID)?.uuidString == udid }) else {
    fail("No Simulator has this id")
}
guard (device.value(forKey: "state") as? NSNumber)?.intValue == 3 else { fail("The Simulator is not booted") }

let initName = "initWithDevice:error:"
guard let clientClass = NSClassFromString("SimulatorKit.SimDeviceLegacyHIDClient")
        ?? NSClassFromString("_TtC12SimulatorKit24SimDeviceLegacyHIDClient"),
    let allocImp = classImp(clientClass, "alloc"),
    let allocated = unsafeBitCast(allocImp, to: AllocFn.self)(clientClass, NSSelectorFromString("alloc"))?
        .takeUnretainedValue(),
    let initImp = instanceImp(allocated, initName),
    let client = unsafeBitCast(initImp, to: InitFn.self)(allocated, NSSelectorFromString(initName), device, nil)?
        .takeUnretainedValue()
else { fail("The Simulator's keyboard could not be reached") }

let sendName = "sendWithMessage:freeWhenDone:completionQueue:completion:"
guard let sendImp = instanceImp(client, sendName) else { fail("The Simulator's keyboard takes no messages") }
let send = unsafeBitCast(sendImp, to: SendFn.self)
let sendSelector = NSSelectorFromString(sendName)
let queue = DispatchQueue(label: "momo.sim-keyboard")

final class Outcome: @unchecked Sendable {
    var failure: String?
}

func press(_ usage: UInt32, down: Bool) -> String? {
    guard let message = keyboardMessage(usage, down ? 1 : 2) else { return "The key could not be made" }
    let done = DispatchSemaphore(value: 0)
    let outcome = Outcome()
    send(client, sendSelector, message, ObjCBool(true), queue) { error in
        outcome.failure = error.map { $0.localizedDescription }
        done.signal()
    }
    if done.wait(timeout: .now() + 3) == .timedOut { return "The Simulator did not take the key" }
    return outcome.failure
}

say("ready")
while let line = readLine() {
    let parts = line.split(separator: " ")
    guard parts.count == 3, parts[0] == "key", let usage = UInt32(parts[1]), let modifiers = UInt32(parts[2]),
        usage <= 0xFF, modifiers <= 3
    else {
        say("err Unknown command")
        continue
    }
    var held: [UInt32] = []
    if modifiers & 2 != 0 { held.append(0xE3) }
    if modifiers & 1 != 0 { held.append(0xE1) }
    var failure: String? = nil
    for modifier in held { failure = failure ?? press(modifier, down: true) }
    failure = failure ?? press(usage, down: true)
    let released = press(usage, down: false)
    for modifier in held.reversed() { _ = press(modifier, down: false) }
    failure = failure ?? released
    say(failure.map { "err " + $0 } ?? "ok")
}
"#;
