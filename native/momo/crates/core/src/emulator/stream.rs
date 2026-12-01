//! A device screen as a continuous stream (Orca's scrcpy video registry): one per page and view (`owner` = the
//! calling page's lane key, `view` = the panel), kept here until the page stops it, starts another in the same view
//! (a device switch), stops asking (`IDLE`: a closed tab, a reloaded or disconnected page), the device goes away or
//! the core shuts down. Each end kills and reaps its helper before `stop` answers, and takes down scrcpy's adb
//! forward, so no `adb`, scrcpy server or screenshot run outlives its stream.
//!
//! - **Video** (Android, scrcpy installed): scrcpy's own server (`scrcpy-server` beside the `scrcpy` binary, run by
//!   the same version) is pushed to the device as `momo-scrcpy-server.jar` and started over `adb shell` with no
//!   control, no audio and the frame headers on (`send_frame_meta`), reached through `adb forward tcp:0`. Each H.264
//!   packet is queued for the page; a config packet (SPS/PPS: the first, and a new one after each rotation) is put
//!   in front of the next frame, which then carries `codec` (`avc1.PPCCLL`) so the page configures its decoder again
//!   at the new size. The queue holds at most `QUEUE_BYTES`/`QUEUE_PACKETS`: past that it is dropped, the next answer
//!   says `reset`, and packets resume at the next key frame (the server is asked for one every 2 s).
//! - **Frames** (a Simulator, an Android device without scrcpy, or `prefer: "frames"`): one PNG at a time
//!   (`capture`), the next taken only after the page fetched the last (at most one stored, at most 4 a second), each
//!   with its size and orientation, so a rotation shows as a new size and a tap maps onto the turned screen.
//!
//! `streamNext {stream, after}` answers at once when something newer than `after` waits, else within `POLL_WAIT`:
//! `{seq, frame?: {png, width, height, orientation}, packets?: [{key, pts, codec?, data}], reset?, error?}` or
//! `{ended: {code, message}}`, after which the stream is gone.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde_json::{Value, json};
use tokio::io::AsyncReadExt;
use tokio::net::TcpStream;
use tokio::process::{Child, Command};
use tokio::sync::{Notify, watch};
use tokio::task::JoinHandle;

use super::{Platform, Run, TEXT_MAX, Tools, adb, capture, end_child, failed, find_tool, png_size};
use crate::server::Fault;

/// How long one `streamNext` waits for something new.
pub(crate) const POLL_WAIT: Duration = Duration::from_secs(10);
/// A stream nobody asked for this long ends: its page closed, reloaded or lost its link.
pub(crate) const IDLE: Duration = Duration::from_secs(20);
/// Video packets waiting for the page, at most.
pub(super) const QUEUE_BYTES: usize = 8 * 1024 * 1024;
pub(super) const QUEUE_PACKETS: usize = 240;
/// One packet scrcpy says it sends, at most (a 4K key frame is well under it).
const PACKET_MAX: usize = 8 * 1024 * 1024;
/// One answer's packets, at most (the rest wait for the next).
const ANSWER_BYTES: usize = 2 * 1024 * 1024;
/// Pictures at most this often (a Simulator's `simctl io screenshot` alone takes a few hundred ms).
const FRAME_GAP: Duration = Duration::from_millis(250);
/// Pictures that fail in a row before the stream ends (the device went away).
const FAILURES_TO_END: u32 = 3;
/// scrcpy's server on the device, under Momo's own name so a person's own scrcpy keeps its file.
const DEVICE_JAR: &str = "/data/local/tmp/momo-scrcpy-server.jar";
/// The longest edge of the video, in pixels.
const VIDEO_MAX_SIZE: u32 = 1280;
/// Streams one page keeps at once (any view name it likes): its oldest ends for a new one past this.
pub(super) const MAX_STREAMS_PER_OWNER: usize = 4;
/// Streams on this computer at once, every page's together: a start past this is refused.
pub(super) const MAX_STREAMS_TOTAL: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    Video,
    Frames,
}

impl Mode {
    fn name(self) -> &'static str {
        match self {
            Mode::Video => "video",
            Mode::Frames => "frames",
        }
    }
}

/// What a stream shows and how.
pub(crate) struct Spec {
    pub platform: Platform,
    pub id: String,
    pub tools: Tools,
    /// scrcpy's video when it can (Android); pictures otherwise.
    pub video: bool,
    pub idle: Duration,
}

#[derive(Debug)]
pub(super) struct Packet {
    pub pts: u64,
    pub key: bool,
    pub codec: Option<String>,
    pub data: Vec<u8>,
}

struct Frame {
    png: Vec<u8>,
    width: u32,
    height: u32,
}

struct State {
    seq: u64,
    frame: Option<Arc<Frame>>,
    /// The `seq` of the last picture the page fetched.
    taken: u64,
    packets: VecDeque<(u64, Packet)>,
    bytes: usize,
    /// Packets were dropped since the page's last answer: its decoder starts again at the next key frame.
    reset: bool,
    awaiting_key: bool,
    /// The last config packet, and whether the next frame carries it (a new one, or one dropped with the queue).
    config: Option<Vec<u8>>,
    config_fresh: bool,
    ended: Option<(String, String)>,
    error: Option<String>,
    error_told: bool,
    helper_pid: Option<u32>,
    polling: u32,
    last_poll: Instant,
}

pub(super) struct Stream {
    pub id: u64,
    owner: String,
    view: String,
    pub mode: Mode,
    state: Mutex<State>,
    /// Something new for the page.
    changed: Notify,
    /// The page took the last picture.
    wanted: Notify,
    stop: watch::Sender<bool>,
    task: Mutex<Option<JoinHandle<()>>>,
}

fn lock(state: &Mutex<State>) -> std::sync::MutexGuard<'_, State> {
    state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Stream {
    pub(super) fn new(id: u64, owner: &str, view: &str, mode: Mode) -> Stream {
        Stream {
            id,
            owner: owner.to_owned(),
            view: view.to_owned(),
            mode,
            state: Mutex::new(State {
                seq: 0,
                frame: None,
                taken: 0,
                packets: VecDeque::new(),
                bytes: 0,
                reset: false,
                awaiting_key: false,
                config: None,
                config_fresh: false,
                ended: None,
                error: None,
                error_told: false,
                helper_pid: None,
                polling: 0,
                last_poll: Instant::now(),
            }),
            changed: Notify::new(),
            wanted: Notify::new(),
            stop: watch::channel(false).0,
            task: Mutex::new(None),
        }
    }

    fn stopping(&self) -> watch::Receiver<bool> {
        self.stop.subscribe()
    }

    #[cfg(all(test, unix))]
    pub fn helper_pid(&self) -> Option<u32> {
        lock(&self.state).helper_pid
    }

    fn put_frame(&self, png: Vec<u8>) {
        let Some((width, height)) = png_size(&png) else {
            return;
        };
        let mut state = lock(&self.state);
        state.seq += 1;
        // The picture before it, taken or not, is dropped: the page only ever wants the newest.
        state.frame = Some(Arc::new(Frame { png, width, height }));
        state.error = None;
        drop(state);
        self.changed.notify_waiters();
    }

    fn picture_taken(&self) -> bool {
        let state = lock(&self.state);
        state.frame.is_none() || state.taken >= state.seq
    }

    fn set_error(&self, message: String) {
        let mut state = lock(&self.state);
        state.error = Some(message);
        state.error_told = false;
        drop(state);
        self.changed.notify_waiters();
    }

    fn end(&self, code: &str, message: &str) {
        let mut state = lock(&self.state);
        if state.ended.is_none() {
            state.ended = Some((code.to_owned(), message.to_owned()));
        }
        drop(state);
        self.changed.notify_waiters();
    }

    /// One packet from scrcpy. A config packet (SPS/PPS) is kept and put in front of the next frame; a frame is
    /// queued, unless the queue is full: then everything waiting is dropped and the next answer says `reset`, frames
    /// are skipped until the next key frame, and that one carries the config again so the page's decoder restarts.
    pub(super) fn put_packet(&self, config: bool, key: bool, pts: u64, data: Vec<u8>) {
        let mut state = lock(&self.state);
        if config {
            state.config = Some(data);
            state.config_fresh = true;
            return;
        }
        if state.awaiting_key && !key {
            return;
        }
        if state.packets.len() >= QUEUE_PACKETS || state.bytes + data.len() > QUEUE_BYTES {
            state.packets.clear();
            state.bytes = 0;
            state.reset = true;
            state.config_fresh = true;
            if !key {
                state.awaiting_key = true;
                return;
            }
        }
        state.awaiting_key = false;
        let (codec, data) = match (state.config_fresh, &state.config) {
            (true, Some(config)) => {
                let mut merged = config.clone();
                merged.extend_from_slice(&data);
                (avc_codec(config), merged)
            }
            _ => (None, data),
        };
        state.config_fresh = false;
        state.seq += 1;
        let seq = state.seq;
        state.bytes += data.len();
        state.packets.push_back((
            seq,
            Packet {
                pts,
                key,
                codec,
                data,
            },
        ));
        drop(state);
        self.changed.notify_waiters();
    }

    /// The page's ask for what is newer than `after` (see the module comment).
    pub async fn next(&self, after: u64, wait: Duration) -> Value {
        {
            let mut state = lock(&self.state);
            state.polling += 1;
            state.last_poll = Instant::now();
        }
        let deadline = tokio::time::Instant::now() + wait;
        let answer = loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if let Some(answer) = self.ready(after) {
                break answer;
            }
            if tokio::time::timeout_at(deadline, changed).await.is_err() {
                let state = lock(&self.state);
                let mut idle = json!({"seq": after});
                if let Some(error) = &state.error {
                    idle["error"] = json!(error);
                }
                break idle;
            }
        };
        {
            let mut state = lock(&self.state);
            state.polling -= 1;
            state.last_poll = Instant::now();
        }
        if answer.get("ended").is_some() {
            registry().forget(self.id);
        }
        answer
    }

    fn ready(&self, after: u64) -> Option<Value> {
        let mut state = lock(&self.state);
        if let Some((code, message)) = &state.ended
            && state.packets.is_empty()
        {
            return Some(json!({"ended": {"code": code, "message": message}}));
        }
        let b64 = &base64::engine::general_purpose::STANDARD;
        match self.mode {
            Mode::Frames => {
                if state.seq <= after || state.frame.is_none() {
                    // A failed picture is told once, at once; the stream goes on trying.
                    let error = state.error.clone().filter(|_| !state.error_told)?;
                    state.error_told = true;
                    return Some(json!({"seq": after, "error": error}));
                }
                let frame = state.frame.clone()?;
                state.taken = state.seq;
                let seq = state.seq;
                drop(state);
                self.wanted.notify_one();
                Some(json!({"seq": seq, "frame": {
                    "png": b64.encode(&frame.png),
                    "width": frame.width,
                    "height": frame.height,
                    "orientation": if frame.width > frame.height { "landscape" } else { "portrait" },
                }}))
            }
            Mode::Video => {
                if state.packets.is_empty() {
                    return None;
                }
                let mut packets = Vec::new();
                let mut size = 0;
                let mut seq = after;
                while let Some((_, packet)) = state.packets.front() {
                    if !packets.is_empty() && size + packet.data.len() > ANSWER_BYTES {
                        break;
                    }
                    let Some((at, packet)) = state.packets.pop_front() else {
                        break;
                    };
                    size += packet.data.len();
                    state.bytes -= packet.data.len();
                    seq = at;
                    let mut entry = json!({"key": packet.key, "pts": packet.pts, "data": b64.encode(&packet.data)});
                    if let Some(codec) = packet.codec {
                        entry["codec"] = json!(codec);
                    }
                    packets.push(entry);
                }
                let reset = std::mem::take(&mut state.reset);
                Some(json!({"seq": seq, "packets": packets, "reset": reset}))
            }
        }
    }

    fn idle_for(&self, idle: Duration) -> bool {
        let state = lock(&self.state);
        state.polling == 0 && state.last_poll.elapsed() >= idle
    }
}

/// `avc1.PPCCLL` from the SPS in an Annex B config packet, as WebCodecs names an H.264 stream.
pub(super) fn avc_codec(config: &[u8]) -> Option<String> {
    let mut at = 0;
    while at + 3 < config.len() {
        let start = if config[at..].starts_with(&[0, 0, 0, 1]) {
            4
        } else if config[at..].starts_with(&[0, 0, 1]) {
            3
        } else {
            at += 1;
            continue;
        };
        let nal = at + start;
        if nal + 3 < config.len() && config[nal] & 0x1f == 7 {
            return Some(format!(
                "avc1.{:02x}{:02x}{:02x}",
                config[nal + 1],
                config[nal + 2],
                config[nal + 3]
            ));
        }
        at = nal;
    }
    None
}

pub(crate) struct Registry {
    streams: Mutex<HashMap<u64, Arc<Stream>>>,
    next: AtomicU64,
}

pub(crate) fn registry() -> &'static Registry {
    static REGISTRY: LazyLock<Registry> = LazyLock::new(|| Registry {
        streams: Mutex::new(HashMap::new()),
        next: AtomicU64::new(1),
    });
    &REGISTRY
}

impl Registry {
    fn streams(&self) -> std::sync::MutexGuard<'_, HashMap<u64, Arc<Stream>>> {
        self.streams
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Starts `spec`'s stream for `owner`'s `view`, ending the one that view showed before, and `owner`'s oldest
    /// past `MAX_STREAMS_PER_OWNER`; refused past `MAX_STREAMS_TOTAL` (`emulator_stream_limit`).
    pub async fn start(&self, owner: &str, view: &str, spec: Spec) -> Result<Value, Fault> {
        let previous: Vec<u64> = self
            .streams()
            .values()
            .filter(|stream| stream.owner == owner && stream.view == view)
            .map(|stream| stream.id)
            .collect();
        for id in previous {
            self.stop(id, owner).await;
        }
        // Refused before any helper starts; checked again as it joins the list, which only that decides.
        if admit(&self.streams(), owner, view).is_none() {
            return Err(too_many());
        }
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let mut fallback = None;
        let mut display = None;
        let video = if spec.video && spec.platform == Platform::Android {
            match VideoSession::open(&spec).await {
                Ok(session) => {
                    display = session.display;
                    Some(session)
                }
                Err(fault) => {
                    fallback = Some(json!({"code": fault.code, "message": fault.message}));
                    None
                }
            }
        } else {
            None
        };
        let mode = if video.is_some() {
            Mode::Video
        } else {
            Mode::Frames
        };
        let stream = Arc::new(Stream::new(id, owner, view, mode));
        let pump = {
            let stream = Arc::clone(&stream);
            let stop = stream.stopping();
            match video {
                Some(session) => tokio::spawn(pump_video(stream, session, stop)),
                None => tokio::spawn(pump_frames(
                    stream,
                    spec.tools,
                    spec.platform,
                    spec.id,
                    stop,
                )),
            }
        };
        *stream
            .task
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(pump);
        // A view shows one stream: an older start for it that raced this one (its video took longer to open) ends
        // for this one, and this one ends when a newer start already took the view. Then the caps (`admit`).
        let joined = {
            let mut streams = self.streams();
            let newer = streams
                .values()
                .any(|other| other.owner == owner && other.view == view && other.id > id);
            if newer {
                Err(Fault::new(
                    "emulator_stream_stopped",
                    "A newer start replaced this device stream",
                ))
            } else if let Some(ending) = admit(&streams, owner, view) {
                let ending: Vec<Arc<Stream>> = ending
                    .iter()
                    .filter_map(|other| streams.remove(other))
                    .collect();
                streams.insert(id, Arc::clone(&stream));
                Ok(ending)
            } else {
                Err(too_many())
            }
        };
        match joined {
            Ok(ending) => {
                for other in ending {
                    finish(&other).await;
                }
            }
            Err(fault) => {
                finish(&stream).await;
                return Err(fault);
            }
        }
        tokio::spawn(watch_idle(Arc::clone(&stream), spec.idle));
        let mut started = json!({"stream": id, "mode": mode.name()});
        if let Some(fallback) = fallback {
            started["fallback"] = fallback;
        }
        if let Some((width, height)) = display {
            started["display"] = json!({"width": width, "height": height});
        }
        Ok(started)
    }

    /// `owner`'s stream `id`; another page's is as unknown as one that never was.
    pub fn get(&self, id: u64, owner: &str) -> Result<Arc<Stream>, Fault> {
        self.streams()
            .get(&id)
            .filter(|stream| stream.owner == owner)
            .cloned()
            .ok_or_else(|| Fault::new("emulator_stream_gone", "This device stream has ended"))
    }

    fn forget(&self, id: u64) {
        self.streams().remove(&id);
    }

    /// Ends `owner`'s stream `id`: its helper is killed and reaped, its forward removed, before this returns.
    pub async fn stop(&self, id: u64, owner: &str) {
        let stream = {
            let mut streams = self.streams();
            match streams.get(&id) {
                Some(stream) if stream.owner == owner => streams.remove(&id),
                _ => None,
            }
        };
        if let Some(stream) = stream {
            finish(&stream).await;
        }
    }

    pub async fn stop_all(&self) {
        let all: Vec<Arc<Stream>> = self.streams().drain().map(|(_, stream)| stream).collect();
        for stream in all {
            finish(&stream).await;
        }
    }

    #[cfg(all(test, unix))]
    pub fn count_for(&self, owner: &str) -> usize {
        self.streams()
            .values()
            .filter(|stream| stream.owner == owner)
            .count()
    }
}

/// The streams that end for a new one of `owner`'s in `view` (that view's own, then `owner`'s oldest past
/// `MAX_STREAMS_PER_OWNER`), or `None` when it would make more than `MAX_STREAMS_TOTAL`.
fn admit(streams: &HashMap<u64, Arc<Stream>>, owner: &str, view: &str) -> Option<Vec<u64>> {
    let mut mine: Vec<&Arc<Stream>> = streams
        .values()
        .filter(|stream| stream.owner == owner)
        .collect();
    mine.sort_by_key(|stream| stream.id);
    let (mut ending, others): (Vec<u64>, Vec<u64>) = (
        mine.iter()
            .filter(|stream| stream.view == view)
            .map(|stream| stream.id)
            .collect(),
        mine.iter()
            .filter(|stream| stream.view != view)
            .map(|stream| stream.id)
            .collect(),
    );
    let excess = (others.len() + 1).saturating_sub(MAX_STREAMS_PER_OWNER);
    ending.extend_from_slice(&others[..excess]);
    (streams.len() - ending.len() < MAX_STREAMS_TOTAL).then_some(ending)
}

fn too_many() -> Fault {
    Fault::new(
        "emulator_stream_limit",
        format!("At most {MAX_STREAMS_TOTAL} device streams run at once"),
    )
}

async fn finish(stream: &Stream) {
    let _ = stream.stop.send(true);
    stream.end("emulator_stream_stopped", "The device stream was stopped");
    let task = stream
        .task
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    if let Some(task) = task {
        let _ = tokio::time::timeout(Duration::from_secs(10), task).await;
    }
}

/// Ends the stream once nobody asked for it for `idle`.
async fn watch_idle(stream: Arc<Stream>, idle: Duration) {
    let mut stop = stream.stopping();
    let tick = (idle / 4).clamp(Duration::from_millis(20), Duration::from_secs(2));
    loop {
        tokio::select! {
            () = tokio::time::sleep(tick) => {}
            _ = stop.changed() => return,
        }
        if *stop.borrow() {
            return;
        }
        if stream.idle_for(idle) {
            let owner = stream.owner.clone();
            registry().stop(stream.id, &owner).await;
            return;
        }
    }
}

async fn stopped(stop: &mut watch::Receiver<bool>) {
    while !*stop.borrow_and_update() {
        if stop.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

/// Pictures, each taken after the page fetched the one before.
async fn pump_frames(
    stream: Arc<Stream>,
    tools: Tools,
    platform: Platform,
    id: String,
    mut stop: watch::Receiver<bool>,
) {
    let mut failures = 0;
    loop {
        while !stream.picture_taken() {
            tokio::select! {
                () = stream.wanted.notified() => {}
                () = stopped(&mut stop) => return,
            }
        }
        let started = tokio::time::Instant::now();
        match capture(&tools, platform, &id, Some(stream.stopping())).await {
            Ok(png) => {
                failures = 0;
                stream.put_frame(png);
            }
            Err(_) if *stop.borrow() => return,
            Err(fault) => {
                failures += 1;
                if failures >= FAILURES_TO_END {
                    stream.end("emulator_device_gone", &fault.message);
                    return;
                }
                stream.set_error(fault.message);
            }
        }
        tokio::select! {
            () = tokio::time::sleep_until(started + FRAME_GAP) => {}
            () = stopped(&mut stop) => return,
        }
    }
}

/// scrcpy's video of one device: its server's `adb shell`, the forward that reaches it, the socket.
struct VideoSession {
    tools: Tools,
    serial: String,
    port: u16,
    shell: Option<Child>,
    socket: Option<TcpStream>,
    display: Option<(u32, u32)>,
}

impl VideoSession {
    async fn open(spec: &Spec) -> Result<VideoSession, Fault> {
        let tools = &spec.tools;
        let serial = spec.id.as_str();
        let server = Scrcpy::find(tools).await?;
        adb(
            tools,
            Run {
                wait: Duration::from_secs(30),
                ..Run::new(
                    "adb",
                    &["-s", serial, "push", path_arg(&server.jar)?, DEVICE_JAR],
                    &tools.path,
                    TEXT_MAX,
                )
            },
            None,
        )
        .await?;
        let scid = format!("{:08x}", scid());
        let socket_name = format!("localabstract:scrcpy_{scid}");
        let forwarded = adb(
            tools,
            Run::new(
                "adb",
                &["-s", serial, "forward", "tcp:0", &socket_name],
                &tools.path,
                TEXT_MAX,
            ),
            None,
        )
        .await?;
        let port: u16 = String::from_utf8_lossy(&forwarded)
            .trim()
            .parse()
            .map_err(|_| failed("adb did not forward a port"))?;
        let mut session = VideoSession {
            tools: tools.clone(),
            serial: serial.to_owned(),
            port,
            shell: None,
            socket: None,
            display: None,
        };
        match session.connect(&server, &scid).await {
            Ok(()) => Ok(session),
            Err(fault) => {
                session.close().await;
                Err(fault)
            }
        }
    }

    async fn connect(&mut self, server: &Scrcpy, scid: &str) -> Result<(), Fault> {
        let classpath = format!("CLASSPATH={DEVICE_JAR}");
        let scid = format!("scid={scid}");
        let max_size = format!("max_size={VIDEO_MAX_SIZE}");
        // `adb shell` hands these words to the device's shell: each is a constant, a checked version or a number.
        let args = [
            "-s",
            self.serial.as_str(),
            "shell",
            classpath.as_str(),
            "app_process",
            "/",
            "com.genymobile.scrcpy.Server",
            server.version.as_str(),
            scid.as_str(),
            "log_level=warn",
            "audio=false",
            "control=false",
            "tunnel_forward=true",
            "send_device_meta=false",
            "send_dummy_byte=true",
            "send_codec_meta=true",
            "send_frame_meta=true",
            max_size.as_str(),
            "max_fps=30",
            "video_codec=h264",
            "video_codec_options=i-frame-interval=2",
            "cleanup=true",
        ];
        let program = find_tool("adb", &self.tools.path)?;
        let mut shell = Command::new(program);
        #[cfg(windows)]
        shell.creation_flags(super::CREATE_NO_WINDOW);
        let mut shell = shell
            .args(args)
            .env("PATH", super::search_path(&self.tools.path))
            // An open stdin the shell never reads: it ends with this process.
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| failed(error.to_string()))?;
        let display = adb(
            &self.tools,
            Run::new(
                "adb",
                &["-s", self.serial.as_str(), "shell", "wm", "size"],
                &self.tools.path,
                TEXT_MAX,
            ),
            None,
        )
        .await
        .ok()
        .and_then(|said| display_size(&String::from_utf8_lossy(&said)));
        self.display = display;
        // The forward accepts at once and closes when nothing listens on the device yet: the server's one byte says
        // it does. Up to 10 s for a slow device to start it.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        let socket = loop {
            if let Ok(Some(status)) = shell.try_wait() {
                return Err(failed(format!("scrcpy's server ended ({status})")));
            }
            if let Ok(mut socket) = TcpStream::connect(("127.0.0.1", self.port)).await {
                let mut byte = [0u8; 1];
                if let Ok(Ok(1)) =
                    tokio::time::timeout(Duration::from_secs(2), socket.read(&mut byte)).await
                {
                    break socket;
                }
            }
            if tokio::time::Instant::now() >= deadline {
                self.shell = Some(shell);
                return Err(failed("scrcpy's server did not start"));
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        self.shell = Some(shell);
        self.socket = Some(socket);
        // Codec meta: the codec id, then the first width and height.
        let mut meta = [0u8; 12];
        let socket = self.socket.as_mut().ok_or_else(|| failed("no socket"))?;
        tokio::time::timeout(Duration::from_secs(10), socket.read_exact(&mut meta))
            .await
            .map_err(|_| failed("scrcpy's server sent no video"))?
            .map_err(|error| failed(error.to_string()))?;
        if &meta[0..4] != b"h264" {
            return Err(failed("scrcpy's server sent another codec"));
        }
        Ok(())
    }

    /// Ends the server's shell (killed and reaped), the socket and the forward.
    async fn close(&mut self) {
        self.socket.take();
        if let Some(mut shell) = self.shell.take() {
            end_child(&mut shell).await;
        }
        let port = format!("tcp:{}", self.port);
        let _ = adb(
            &self.tools,
            Run::new(
                "adb",
                &["-s", self.serial.as_str(), "forward", "--remove", &port],
                &self.tools.path,
                TEXT_MAX,
            ),
            None,
        )
        .await;
    }
}

/// `wm size`: the override size when set, else the physical one, in the device's natural orientation.
pub(super) fn display_size(said: &str) -> Option<(u32, u32)> {
    let size = |prefix: &str| {
        said.lines().find_map(|line| {
            let (width, height) = line.trim().strip_prefix(prefix)?.trim().split_once('x')?;
            Some((width.trim().parse().ok()?, height.trim().parse().ok()?))
        })
    };
    size("Override size:").or_else(|| size("Physical size:"))
}

fn path_arg(path: &Path) -> Result<&str, Fault> {
    path.to_str()
        .filter(|path| !path.starts_with('-'))
        .ok_or_else(|| failed("scrcpy's server has an unusable path"))
}

/// A 31-bit id for this server's socket name.
fn scid() -> u32 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.subsec_nanos())
        .unwrap_or(0);
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let count = COUNT.fetch_add(1, Ordering::Relaxed) as u32;
    (nanos ^ std::process::id().rotate_left(16) ^ count.wrapping_mul(0x9e37_79b9)) & 0x7fff_ffff
}

/// The installed scrcpy: its version (its server only runs for the same) and its server file.
struct Scrcpy {
    version: String,
    jar: PathBuf,
}

impl Scrcpy {
    async fn find(tools: &Tools) -> Result<Scrcpy, Fault> {
        let binary = find_tool("scrcpy", &tools.path)
            .map_err(|_| Fault::new("scrcpy_missing", "scrcpy is not installed"))?;
        let said = super::run("scrcpy", &["--version"], &tools.path, TEXT_MAX)
            .await
            .map_err(|fault| Fault::new("scrcpy_missing", fault.message))?;
        let version = scrcpy_version(&String::from_utf8_lossy(&said))
            .ok_or_else(|| Fault::new("scrcpy_missing", "scrcpy did not say its version"))?;
        let jar = server_jar(&binary)
            .ok_or_else(|| Fault::new("scrcpy_missing", "scrcpy's server file is missing"))?;
        Ok(Scrcpy { version, jar })
    }
}

/// `scrcpy 3.1 <https://…>` → `3.1`: digits and dots only, as it goes onto the device's command line.
pub(super) fn scrcpy_version(said: &str) -> Option<String> {
    let version = said
        .lines()
        .next()?
        .strip_prefix("scrcpy ")?
        .split_whitespace()
        .next()?;
    let valid = !version.is_empty()
        && version.len() <= 16
        && version.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        && version.bytes().next().is_some_and(|b| b.is_ascii_digit());
    valid.then(|| version.to_owned())
}

/// scrcpy's server: `SCRCPY_SERVER_PATH` (scrcpy's own variable), else `share/scrcpy/scrcpy-server` beside the
/// binary's folder (Homebrew, a Linux package; also through the binary's link) or the file beside it (Windows).
pub(super) fn server_jar(binary: &Path) -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("SCRCPY_SERVER_PATH").map(PathBuf::from)
        && path.is_file()
    {
        return Some(path);
    }
    let mut bins = vec![binary.to_path_buf()];
    if let Ok(real) = std::fs::canonicalize(binary) {
        bins.push(real);
    }
    bins.iter()
        .filter_map(|bin| bin.parent())
        .flat_map(|dir| {
            [
                dir.join("../share/scrcpy/scrcpy-server"),
                dir.join("scrcpy-server"),
            ]
        })
        .find(|candidate| candidate.is_file())
}

/// Packets until the stream stops, the server ends or the socket closes.
async fn pump_video(
    stream: Arc<Stream>,
    mut session: VideoSession,
    mut stop: watch::Receiver<bool>,
) {
    lock(&stream.state).helper_pid = session.shell.as_ref().and_then(Child::id);
    let ended = {
        let (Some(socket), Some(shell)) = (session.socket.as_mut(), session.shell.as_mut()) else {
            stream.end("emulator_failed", "scrcpy's server is not running");
            session.close().await;
            return;
        };
        tokio::select! {
            () = stopped(&mut stop) => None,
            read = read_packets(&stream, socket) => Some(read),
            status = shell.wait() => Some(Err(failed(match status {
                Ok(status) => format!("scrcpy's server ended ({status})"),
                Err(error) => error.to_string(),
            }))),
        }
    };
    session.close().await;
    match ended {
        None => {}
        Some(Ok(())) => stream.end("emulator_stream_ended", "The device stopped sending video"),
        Some(Err(fault)) => stream.end("emulator_stream_ended", &fault.message),
    }
}

async fn read_packets(stream: &Stream, socket: &mut TcpStream) -> Result<(), Fault> {
    loop {
        let mut header = [0u8; 12];
        match socket.read_exact(&mut header).await {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(error) => return Err(failed(error.to_string())),
        }
        let pts_flags = u64::from_be_bytes(header[0..8].try_into().unwrap_or_default());
        let len = u32::from_be_bytes(header[8..12].try_into().unwrap_or_default()) as usize;
        if len == 0 || len > PACKET_MAX {
            return Err(failed("scrcpy's server sent a packet out of bounds"));
        }
        let mut data = vec![0u8; len];
        socket
            .read_exact(&mut data)
            .await
            .map_err(|error| failed(error.to_string()))?;
        let config = pts_flags & (1 << 63) != 0;
        let key = pts_flags & (1 << 62) != 0;
        stream.put_packet(config, key, pts_flags & ((1 << 62) - 1), data);
    }
}
