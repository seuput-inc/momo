//! The computer's heavy slots: one counting pool per user and computer that every heavy command (a test suite, a
//! build, a type check) takes a place in, so several projects and sessions never run more of them at once than the
//! machine holds.
//!
//! The pool is a folder of files any program can join (`pool_dir`): `slot.<i>` for `0 ≤ i < size`, each held by an
//! exclusive OS file lock (`flock`, Windows `LockFileEx`) for as long as its holder lives, so a holder that dies or is
//! killed gives its place back at once and nothing has to judge a stale owner. `slot.<i>.owner` says who holds it (JSON,
//! read only while the lock is held). `counter` serializes publishing tickets and claiming slots. A waiter locks
//! `queue/<number>.<pid>` until admitted or cancelled. A release may pass older normal tickets once; the number of
//! the admitted release protects those tickets from every subsequent release. Legacy FIFO tickets are barriers.
//! A disk-bound waiter yields to checks that fit for a bounded time, then holds its place until it can start.
//! A ticket whose lock is free belongs to a waiter that died.
//!
//! Lock identities stay stable while admission follows the current memory sample.
//!
//! Nesting: a holder puts `MOMO_HEAVY_HELD` (its own pid) in its command's environment; a heavy command started
//! under it (a check script that wraps each step) runs inside its holder's place instead of waiting on itself.
//!
//! Known writes reserve incremental bytes by volume. Recognized supervised jobs with no estimate reserve their
//! enrolled volumes exclusively. Detached holders retain the legacy free-space floor. `admission-off` disables
//! start checks, not the running command's emergency disk watcher.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

pub const DIR_ENV: &str = "MOMO_HEAVY_DIR";
pub const SLOTS_ENV: &str = "MOMO_HEAVY_SLOTS";
/// A scheduling hint only. Release verdicts still require an explicit --release.
pub const BLOCKING_ENV: &str = "MOMO_CHECK_BLOCKING";
pub const HELD_ENV: &str = "MOMO_HEAVY_HELD";
pub const MIN_FREE_ENV: &str = "MOMO_HEAVY_MIN_FREE_GB";
pub const WRITES_ENV: &str = "MOMO_WRITE_BYTES";
/// Free space under which a running heavy command is stopped, in GB (default `watch::DANGER`); for tests.
pub const DANGER_ENV: &str = "MOMO_HEAVY_DANGER_GB";
/// How often a running heavy command's volumes are read, in milliseconds (default `watch::EVERY`); for tests.
pub const WATCH_MS_ENV: &str = "MOMO_HEAVY_WATCH_MS";

const GIB: u64 = 1024 * 1024 * 1024;
/// Conservative available-RAM reserve required per concurrent heavy slot (Rust/test builds easily peak at 4-6 GB).
pub(crate) const SLOT_MEM_RESERVE: u64 = 5 * GIB;
// Let short checks use spare capacity without letting a stream of them keep consuming recovering space.
// Count from entry, never from the last bypass or change in the disk reading.
const DISK_BYPASS_WINDOW: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(250);
/// A ticket still being made (`.tmp`, locked before it is renamed into the queue) older than this was left by a
/// waiter that died in between.
const TMP_STALE: Duration = Duration::from_secs(60);

/// Heavy slot capacity capped by both proportional CPU share and absolute available RAM (`SLOT_MEM_RESERVE` per slot).
pub(crate) fn jobs_for_memory(available_bytes: u64, total_bytes: u64, cores: usize) -> usize {
    let available = available_bytes.min(total_bytes);
    let cores_share =
        ((u128::from(available) * cores as u128) / u128::from(total_bytes.max(1))) as usize;
    let mem_slots = (available / SLOT_MEM_RESERVE) as usize;
    cores_share.min(mem_slots).max(1)
}

pub(crate) fn cores() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get())
}

/// The pool's folder: `MOMO_HEAVY_DIR`, else `~/.cache/momo/heavy` (`$XDG_CACHE_HOME` when set) on macOS and
/// Linux, `%LOCALAPPDATA%\momo\heavy` on Windows. Fixed per user, never per app profile, so a development or test
/// Momo and a plain shell script share one pool with the installed app.
pub fn pool_dir(env: &dyn Fn(&str) -> Option<String>) -> PathBuf {
    if let Some(dir) = env(DIR_ENV).filter(|d| !d.is_empty()) {
        return PathBuf::from(dir);
    }
    if cfg!(windows) {
        if let Some(local) = env("LOCALAPPDATA").filter(|d| !d.is_empty()) {
            return Path::new(&local).join("momo").join("heavy");
        }
        let profile = env("USERPROFILE").unwrap_or_default();
        return Path::new(&profile)
            .join("AppData")
            .join("Local")
            .join("momo")
            .join("heavy");
    }
    let cache = env("XDG_CACHE_HOME")
        .filter(|d| d.starts_with('/'))
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(&env("HOME").unwrap_or_default()).join(".cache"));
    cache.join("momo").join("heavy")
}

/// Who holds a slot, as `slot.<i>.owner` says.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Owner {
    pub pid: u32,
    pub command: String,
    pub cwd: String,
    /// Milliseconds since the epoch the slot was taken.
    pub since: u64,
    /// Slots this holder took at once (`--all` takes every one).
    pub weight: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
enum Claim {
    Bytes(u64),
    Exclusive,
    Unmetered,
}

impl Claim {
    fn conflicts(self, other: Self) -> bool {
        !matches!(
            (self, other),
            (Self::Bytes(_), Self::Bytes(_)) | (Self::Unmetered, Self::Unmetered)
        )
    }
}

#[cfg(unix)]
pub(crate) type Cpu = bool;

#[cfg(windows)]
pub(crate) type Cpu = WindowsCpu;

#[cfg(any(windows, test))]
#[derive(Clone, Copy, Default)]
pub(crate) struct WindowsCpu {
    idle: u64,
    total: u64,
}

#[cfg(any(windows, test))]
impl WindowsCpu {
    pub(crate) fn from_times(idle: u64, kernel: u64, user: u64) -> Self {
        Self {
            idle,
            total: kernel.saturating_add(user),
        }
    }

    fn busy_since(self, before: Self) -> bool {
        // GetSystemTimes includes idle in kernel. At least 90% busy means
        // idle grew by at most a tenth of the kernel + user delta.
        let total = self.total.saturating_sub(before.total);
        total != 0
            && self
                .idle
                .checked_sub(before.idle)
                .is_some_and(|idle| idle <= total / 10)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MemoryPressure {
    Normal,
    Warn,
    Critical,
}

#[derive(Clone, Copy)]
pub(crate) struct Pressure {
    pub jobs: usize,
    pub available_bytes: u64,
    pub total_bytes: u64,
    pub cpu: Cpu,
    pub critical: bool,
    pub warning: bool,
    pub swap: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "reason", rename_all = "camelCase")]
pub enum WaitReason {
    CriticalMemory,
    GrowingSwap,
    HostLoad,
    UnknownReservation,
    ReservedVolume,
    Disk { free: u64, need: u64 },
    Queue { ahead: usize },
    Slots,
}

impl WaitReason {
    pub fn label(self) -> &'static str {
        match self {
            Self::CriticalMemory => "critical memory pressure",
            Self::GrowingSwap => "memory pressure with growing swap",
            Self::HostLoad => "high host load",
            Self::UnknownReservation => "waiting for a holder with unknown reservations to finish",
            Self::ReservedVolume => "write volume reserved by another job",
            Self::Disk { .. } => "low disk space",
            Self::Queue { .. } => "queued",
            Self::Slots => "no free slots",
        }
    }
}

impl Pressure {
    fn worker_budget(self) -> usize {
        // As in scripts/worker-budget.ts, split headroom between simultaneous sessions
        // and the compiler processes inside each. A pressure warning leaves a single job.
        if self.warning || self.critical {
            1
        } else {
            self.jobs.isqrt().clamp(1, 4)
        }
    }

    fn build_jobs(self) -> usize {
        if self.critical {
            0
        } else if self.warning {
            1
        } else {
            self.jobs
        }
    }

    fn hold(self, before: Self, competing_work: bool) -> Option<WaitReason> {
        #[cfg(unix)]
        let busy = self.cpu;
        #[cfg(windows)]
        let busy = self.cpu.busy_since(before.cpu);
        if self.critical {
            Some(WaitReason::CriticalMemory)
        } else if self.warning && self.swap > before.swap {
            Some(WaitReason::GrowingSwap)
        } else if busy && competing_work {
            Some(WaitReason::HostLoad)
        } else {
            None
        }
    }
}

/// Snapshot of host memory and heavy-slot capacity used to budget worker environments.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BudgetSnapshot {
    pub jobs: usize,
    pub available_bytes: u64,
    pub total_bytes: u64,
    pub warning: bool,
    pub critical: bool,
}

impl BudgetSnapshot {
    /// Parallel build jobs per worker given the host's active worker count.
    pub fn worker_jobs(self, active_workers: usize) -> usize {
        if self.warning || self.critical {
            1
        } else {
            (self.jobs / active_workers.max(1)).isqrt().clamp(1, 4)
        }
    }
}

/// Reads the host's current memory and slot budget snapshot (safe conservative fallback on OS read failure).
pub fn budget_snapshot() -> BudgetSnapshot {
    crate::sys::pressure(false).map_or(
        BudgetSnapshot {
            jobs: 1,
            available_bytes: 0,
            total_bytes: 0,
            warning: true,
            critical: false,
        },
        |p| BudgetSnapshot {
            jobs: p.jobs,
            available_bytes: p.available_bytes,
            total_bytes: p.total_bytes,
            warning: p.warning,
            critical: p.critical,
        },
    )
}

/// Parallel build jobs for a newly started agent on this computer.
pub fn worker_budget() -> usize {
    crate::sys::pressure(false).map_or(1, Pressure::worker_budget)
}

#[derive(Serialize)]
struct SlotRecord<'a> {
    #[serde(flatten)]
    owner: &'a Owner,
    remaining: &'a BTreeMap<u64, Claim>,
}

#[derive(Deserialize)]
struct Reservations {
    remaining: BTreeMap<u64, Claim>,
}

struct LiveReservations {
    occupied: usize,
    claims: Option<BTreeMap<u64, Claim>>,
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Free space a heavy command needs on a volume of `total` bytes before it starts: a tenth of the volume, at least
/// 5 GiB and at most 6 GiB. The floor only has to keep the system's own writes (swap, updates, an app's settings file)
/// alive above `watch::DANGER` (3 GiB); work that declares its writes reserves those bytes on top. A higher floor
/// (it was 20 GiB) deadlocked 256 GB machines whose parallel Rust workers each keep a 4-8 GiB `target/`: free space
/// sat under the floor, so no build could start, and disk care only frees closed worktrees' build output.
pub fn min_free(total: u64) -> u64 {
    (total / 10).clamp(5 * GIB, 6 * GIB)
}

/// Free and total bytes of the volume holding a path.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Disk {
    pub volume: Option<u64>,
    pub path: String,
    pub free: u64,
    pub total: u64,
    /// What a new heavy command needs free there.
    pub need: u64,
}

impl Disk {
    pub fn low(&self) -> bool {
        self.free < self.need
    }
}

pub type Probe = std::sync::Arc<dyn Fn(&Path) -> Option<(Option<u64>, u64, u64)> + Send + Sync>;
pub(crate) type PressureProbe = std::sync::Arc<dyn Fn(bool) -> io::Result<Pressure> + Send + Sync>;

/// The volumes a heavy command writes to: its own folder, the temp folder it is given (`TMPDIR`, Windows `TEMP`/`TMP`)
/// and every folder its arguments name (`--output test-results`, `--outputFile=/Volumes/BACKUP/r.json`), each read on
/// the volume that holds it, so work on an external disk is judged by that disk.
#[derive(Clone)]
pub struct Volumes {
    pub paths: Vec<PathBuf>,
    /// `MOMO_HEAVY_MIN_FREE_GB` in bytes; `None` is `min_free` of each volume.
    pub need: Option<u64>,
    /// Free bytes under which a running command is stopped.
    pub danger: u64,
    /// How often a running command's volumes are read (`MOMO_HEAVY_WATCH_MS`); `None` is `watch::EVERY`.
    pub every: Option<Duration>,
    probe: Probe,
    claims: Result<Option<BTreeMap<PathBuf, u64>>, String>,
    undeclared: Claim,
    wait_for_host_load: bool,
    pressure: PressureProbe,
}

/// The nearest folder of `path` that exists (an output folder is often made by the command itself).
fn existing(path: &Path) -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    crate::development::mounted(path).ok()?;
    for parent in path.ancestors() {
        match fs::metadata(parent) {
            Ok(meta) if meta.is_dir() => return Some(parent.to_owned()),
            Ok(_) => {
                let actual = fs::canonicalize(parent).ok()?;
                return actual.parent().map(Path::to_owned);
            }
            // The volume of a blocked mkdir is known; let the operation report the non-directory.
            Err(e) if e.kind() == io::ErrorKind::NotADirectory => continue,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if fs::symlink_metadata(parent).is_ok() {
                    return None;
                }
            }
            Err(_) => return None,
        }
    }
    None
}

impl Volumes {
    pub fn of_work(cwd: &Path, argv: &[String], env: &dyn Fn(&str) -> Option<String>) -> Volumes {
        let mut paths = vec![cwd.to_path_buf()];
        let temp = if cfg!(windows) {
            env("TEMP").or_else(|| env("TMP"))
        } else {
            env("TMPDIR")
        };
        paths.push(
            temp.filter(|t| !t.is_empty())
                .map_or_else(std::env::temp_dir, PathBuf::from),
        );
        for arg in argv.iter().skip(1) {
            let value = match arg.split_once('=') {
                Some((flag, value)) if flag.starts_with('-') => value,
                _ if arg.starts_with('-') => continue,
                _ => arg.as_str(),
            };
            if value.contains(['/', '\\']) || value.starts_with('.') {
                paths.push(cwd.join(value));
            }
        }
        let home = env("HOME")
            .or_else(|| env("USERPROFILE"))
            .map(PathBuf::from);
        let exe = argv
            .first()
            .and_then(|s| Path::new(s).file_stem())
            .and_then(|s| s.to_str());
        let detected = crate::runner::detect(argv, cwd);
        let kind = detected.kind;
        let cargo = exe == Some("cargo") || kind == crate::runner::Kind::Cargo;
        let bun = matches!(exe, Some("bun" | "bunx"));
        if cargo {
            if let Some(cache) = env("CARGO_HOME")
                .map(PathBuf::from)
                .or_else(|| home.as_ref().map(|p| p.join(".cargo")))
            {
                paths.push(cwd.join(cache));
            }
            if let Some(target) = env("CARGO_TARGET_DIR") {
                paths.push(cwd.join(target));
            }
        }
        if bun {
            if let Some(cache) = env("electron_config_cache") {
                paths.push(cwd.join(cache));
            }
            let cache = env("BUN_INSTALL_CACHE_DIR").map(PathBuf::from).or_else(|| {
                env("BUN_INSTALL")
                    .map(PathBuf::from)
                    .or_else(|| home.as_ref().map(|p| p.join(".bun")))
                    .map(|p| p.join("install/cache"))
            });
            if let Some(cache) = cache {
                paths.push(cwd.join(cache));
            }
        }
        let bootstrap = kind != crate::runner::Kind::Command
            || cargo
                && matches!(
                    argv.get(1).map(String::as_str),
                    Some("build" | "check" | "clippy")
                )
            || bun
                && matches!(
                    argv.get(1).map(String::as_str),
                    Some("install" | "build" | "test")
                );
        let claims = env(WRITES_ENV)
            .map(|s| serde_json::from_str::<BTreeMap<PathBuf, u64>>(&s))
            .transpose()
            .map_err(|e| format!("{WRITES_ENV}: {e}"));
        if let Ok(Some(writes)) = &claims {
            for path in writes.keys() {
                if !paths.contains(path) {
                    paths.push(path.clone());
                }
            }
        }
        let gb_of = |name: &str| {
            env(name)
                .and_then(|v| v.trim().parse::<f64>().ok())
                .filter(|gb| *gb >= 0.0)
                .map(|gb| (gb * GIB as f64) as u64)
        };
        let need = gb_of(MIN_FREE_ENV);
        let danger = gb_of(DANGER_ENV).unwrap_or(crate::watch::DANGER);
        let every = env(WATCH_MS_ENV)
            .and_then(|v| v.trim().parse::<u64>().ok())
            .filter(|ms| *ms > 0)
            .map(Duration::from_millis);
        Volumes {
            paths,
            need,
            claims,
            undeclared: if bootstrap || detected.script.is_some() {
                Claim::Exclusive
            } else {
                Claim::Unmetered
            },
            wait_for_host_load: true,
            pressure: std::sync::Arc::new(crate::sys::pressure),
            danger,
            every,
            probe: std::sync::Arc::new(|path| {
                let dir = existing(path)?;
                let (free, total) = crate::sys::disk_space(&dir)?;
                Some((crate::sys::volume_id(&dir), free, total))
            }),
        }
    }

    /// The same volumes read another way (tests).
    #[cfg(test)]
    pub fn with_probe(mut self, probe: Probe) -> Volumes {
        self.probe = probe;
        self.pressure = std::sync::Arc::new(|_| {
            Ok(Pressure {
                jobs: usize::MAX,
                available_bytes: 64 * GIB,
                total_bytes: 64 * GIB,
                cpu: Cpu::default(),
                critical: false,
                warning: false,
                swap: 0,
            })
        });
        self
    }

    /// Injects a custom memory/swap pressure probe (tests).
    #[cfg(test)]
    pub(crate) fn with_pressure(mut self, pressure: PressureProbe) -> Volumes {
        self.pressure = pressure;
        self
    }

    /// Best-effort memory/swap pressure sample for the running command's watchdog.
    pub(crate) fn read_pressure(&self) -> Option<Pressure> {
        (self.pressure)(false).ok()
    }

    fn measure(&self, for_admission: bool) -> io::Result<Vec<Disk>> {
        let mut out: Vec<Disk> = Vec::new();
        for path in &self.paths {
            let Some((volume, free, total)) = (self.probe)(path) else {
                if for_admission {
                    return Err(io::Error::other(format!(
                        "free space unknown for {}",
                        path.display()
                    )));
                }
                continue;
            };
            if for_admission && volume.is_none() {
                return Err(io::Error::other(format!(
                    "volume identity unknown for {}",
                    path.display()
                )));
            }
            if volume.is_some() && out.iter().any(|d| d.volume == volume) {
                continue;
            }
            out.push(Disk {
                volume,
                path: path.display().to_string(),
                free,
                total,
                need: self.need.unwrap_or_else(|| min_free(total)),
            });
        }
        Ok(out)
    }

    /// A detached holder cannot stop the workload. Its enrolled paths retain the legacy floor.
    pub(crate) fn of_hold(cwd: &Path, env: &dyn Fn(&str) -> Option<String>) -> io::Result<Self> {
        let argv: Vec<String> = env("MOMO_HEAVY_ARGV")
            .map(|text| serde_json::from_str(&text))
            .transpose()?
            .unwrap_or_default();
        let mut volumes = Self::of_work(cwd, &argv, env);
        volumes.undeclared = Claim::Unmetered;
        Ok(volumes)
    }

    pub fn with_writes(mut self, writes: BTreeMap<PathBuf, u64>) -> Self {
        self.paths.extend(writes.keys().cloned());
        self.claims = Ok(Some(writes));
        self
    }

    /// Native work that owns the write targets, not paths guessed from a command line.
    pub fn for_targets(paths: Vec<PathBuf>, writes: Option<BTreeMap<PathBuf, u64>>) -> Self {
        let mut volumes = Self::of_work(&paths[0], &[], &|k| std::env::var(k).ok());
        volumes.paths = paths;
        volumes.claims = Ok(writes);
        volumes.undeclared = Claim::Exclusive;
        // Checkout and seed copy files; the setup hook takes its own lease afterwards.
        volumes.wait_for_host_load = false;
        volumes
    }

    fn demand(&self, disks: &[Disk]) -> io::Result<BTreeMap<u64, Claim>> {
        let claims = self
            .claims
            .as_ref()
            .map_err(|e| io::Error::other(e.clone()))?;
        let Some(paths) = claims else {
            return Ok(disks
                .iter()
                .filter_map(|d| d.volume.map(|id| (id, self.undeclared)))
                .collect());
        };
        let mut claims = BTreeMap::<u64, u64>::new();
        for (path, bytes) in paths {
            if !path.is_absolute() {
                return Err(io::Error::other(format!(
                    "expected absolute write path: {}",
                    path.display()
                )));
            }
            let (Some(id), _, _) = (self.probe)(path).ok_or_else(|| {
                io::Error::other(format!("free space unknown for {}", path.display()))
            })?
            else {
                return Err(io::Error::other(format!(
                    "volume identity unknown for {}",
                    path.display()
                )));
            };
            let total = claims.entry(id).or_default();
            *total = total
                .checked_add(*bytes)
                .ok_or_else(|| io::Error::other("write demand overflow"))?;
        }
        Ok(claims
            .into_iter()
            .map(|(id, n)| (id, Claim::Bytes(n)))
            .collect())
    }

    /// Status and the emergency watcher keep observing the remaining disks even if one disappears.
    pub fn read(&self) -> Vec<Disk> {
        self.measure(false).expect("best-effort disk reading")
    }
}

pub struct Pool {
    adaptive: bool,
    /// Worktree queues follow the machine pool's `admission-off` marker.
    switch: PathBuf,
    pub dir: PathBuf,
    pub size: usize,
    pub volumes: Volumes,
}

/// Slots held for as long as this value lives (or its process does).
pub struct Lease {
    slots: Vec<(usize, File)>,
    dir: PathBuf,
    /// How long the holder waited in the queue.
    pub waited: Duration,
    pub acquired_at: u64,
}

impl Lease {
    pub fn has_slots(&self) -> bool {
        !self.slots.is_empty()
    }

    pub fn slots(&self) -> Vec<usize> {
        self.slots.iter().map(|(i, _)| *i).collect()
    }

    /// A completed phase no longer competes for future bytes. Only shrink a claim already owned by this lease.
    pub fn remaining_on(&self, path: &Path, bytes: u64) -> io::Result<()> {
        let Some((first, _)) = self.slots.first() else {
            return Ok(());
        };
        let id = existing(path)
            .and_then(|p| crate::sys::volume_id(&p))
            .ok_or_else(|| {
                io::Error::other(format!("volume identity unknown for {}", path.display()))
            })?;
        let gate = open_rw(&self.dir.join("counter"))?;
        gate.lock()?;
        let path = self.dir.join(format!("slot.{first}.owner"));
        let record = fs::read(&path)?;
        let owner: Owner = serde_json::from_slice(&record)?;
        let held: Reservations = serde_json::from_slice(&record)?;
        if !matches!(held.remaining.get(&id), Some(Claim::Exclusive))
            && !matches!(held.remaining.get(&id), Some(Claim::Bytes(n)) if *n >= bytes)
        {
            return Err(io::Error::other("next phase exceeds checkout reservation"));
        }
        let remaining = BTreeMap::from([(id, Claim::Bytes(bytes))]);
        fs::write(
            path,
            serde_json::to_vec(&SlotRecord {
                owner: &owner,
                remaining: &remaining,
            })?,
        )
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        for (i, file) in self.slots.drain(..) {
            // The owner record goes first, while the lock still says it is ours.
            let _ = fs::remove_file(self.dir.join(format!("slot.{i}.owner")));
            let _ = file.unlock();
        }
    }
}

/// What waiting looks like, for the line a waiter prints.
pub struct Waiting {
    pub ahead: usize,
    pub holders: Vec<Owner>,
    pub blocked_by: Option<QueueJob>,
    /// The volumes too full to start: waiting is for disk space, not (only) for a slot.
    pub low_disk: Vec<Disk>,
    pub pressure: Option<WaitReason>,
}

impl Waiting {
    pub(crate) fn description(&self) -> String {
        wait_description(self.reason(), &self.low_disk, self.blocked_by.as_ref())
    }

    pub fn reason(&self) -> WaitReason {
        if let Some(disk) = self.low_disk.first() {
            WaitReason::Disk {
                free: disk.free,
                need: disk.need,
            }
        } else if let Some(reason) = self.pressure {
            reason
        } else if self.blocked_by.is_some() {
            WaitReason::Queue { ahead: self.ahead }
        } else {
            WaitReason::Slots
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueJob {
    pub pid: u32,
    pub command: String,
    pub run_id: Option<String>,
}

impl std::fmt::Display for QueueJob {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} (pid {}", self.command, self.pid)?;
        if let Some(id) = &self.run_id {
            write!(f, ", run {id}")?;
        }
        write!(f, ")")
    }
}

/// Last admission decision, published under the queue lock. Never read a locked ticket's bytes on Windows.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Waiter {
    #[serde(flatten)]
    pub job: QueueJob,
    #[serde(flatten)]
    pub reason: WaitReason,
    pub low_disk: Vec<Disk>,
    pub blocked_by: Option<QueueJob>,
    pub disk_priority: bool,
}

impl Waiter {
    fn yields_for_disk(&self, disks: &[Disk]) -> bool {
        // If we see that the older request now fits, defer even before its next poll.
        !self.disk_priority
            && self.low_disk.iter().any(|low| {
                disks
                    .iter()
                    .find(|d| d.volume == low.volume)
                    .is_none_or(|current| current.free < low.need)
            })
    }
}

fn wait_description(reason: WaitReason, low_disk: &[Disk], blocker: Option<&QueueJob>) -> String {
    let mut message = match reason {
        WaitReason::Disk { .. } => {
            let details = low_disk
                .iter()
                .map(|d| {
                    format!(
                        "{} free on {} (needs {})",
                        crate::watch::gb(d.free),
                        d.path,
                        crate::watch::gb(d.need)
                    )
                })
                .collect::<Vec<_>>();
            format!("low disk space: {}", details.join(", "))
        }
        WaitReason::Queue { ahead } => format!("{ahead} ahead in the queue"),
        other => other.label().to_string(),
    };
    if let Some(job) = blocker {
        message.push_str(&format!(", blocked by {job}"));
    }
    message
}

impl std::fmt::Display for Waiter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}: {}",
            self.job,
            wait_description(self.reason, &self.low_disk, self.blocked_by.as_ref())
        )?;
        if self.disk_priority {
            write!(f, " (priority restored)")?;
        }
        Ok(())
    }
}

/// A slot of the pool, as `status` shows it.
#[derive(Serialize, Debug)]
pub struct SlotView {
    pub slot: usize,
    pub owner: Option<Owner>,
    /// Held, but its owner record is not there (being written, or a holder outside this tool).
    pub held: bool,
}

#[derive(Serialize, Debug)]
pub struct Status {
    pub dir: String,
    pub size: usize,
    #[serde(rename = "admissionLimited")]
    pub admission_limited: bool,
    pub slots: Vec<SlotView>,
    /// Live pids in priority order. A disk-bound waiter may yield temporarily.
    pub queue: Vec<u32>,
    pub waiters: Vec<Waiter>,
    /// The volumes this process's heavy commands would write to; a `low` one holds new heavy commands back.
    pub disk: Vec<Disk>,
}

fn try_lock(file: &File) -> io::Result<bool> {
    match file.try_lock() {
        Ok(()) => Ok(true),
        Err(TryLockError::WouldBlock) => Ok(false),
        Err(TryLockError::Error(e)) => Err(e),
    }
}

fn open_rw(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Legacy,
    Normal,
    Release,
}

// Windows locks the ticket's data bytes. Its length can still be read without disturbing the lock.
const NORMAL: &[u8] = b"normal";
const RELEASE: &[u8] = b"release";

struct Turn {
    number: u64,
    pid: u32,
    class: Class,
}

struct Ticket {
    number: u64,
    path: PathBuf,
    _lock: File,
}

fn remove_ticket(path: &Path) {
    let _ = fs::remove_file(path.with_added_extension("blocked"));
    let _ = fs::remove_file(path.with_added_extension("wait"));
    let _ = fs::remove_file(path);
}

impl Drop for Ticket {
    fn drop(&mut self) {
        remove_ticket(&self.path);
    }
}

fn cancelled_wait() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "cancelled while waiting")
}

fn admission_order(turns: &mut [Turn], protected: u64) {
    // Rotate each unprotected run of normals behind the first release that follows it.
    let mut start = 0;
    for i in 0..turns.len() {
        match turns[i].class {
            Class::Normal if turns[i].number > protected => continue,
            Class::Release => turns[start..=i].rotate_right(1),
            Class::Normal | Class::Legacy => {}
        }
        start = i + 1;
    }
}

impl Pool {
    pub fn machine(env: &dyn Fn(&str) -> Option<String>) -> io::Result<Self> {
        let configured = env(SLOTS_ENV)
            .and_then(|v| v.trim().parse::<usize>().ok())
            .filter(|n| *n > 0);
        let mut pool = Self::new(pool_dir(env), configured.unwrap_or_else(cores))?;
        pool.adaptive = configured.is_none();
        Ok(pool)
    }

    /// Light, short disk work (a `git worktree add`) kept apart from the heavy slots: its own queue and slots beside
    /// the machine pool, so a build holding the one slot a memory warning leaves does not hold a checkout for
    /// minutes. It still waits on critical memory, growing swap and the disk floor, and the machine pool's
    /// `admission-off` switch still turns it off.
    pub fn light(env: &dyn Fn(&str) -> Option<String>) -> io::Result<Self> {
        Self::worktree(env, "light")
    }

    /// A managed install has its own queue so a build's exclusive volume reservation cannot block it,
    /// and a cold install cannot block the next checkout. Keep installs sharing a cache volume exclusive.
    pub(crate) fn install(
        env: &dyn Fn(&str) -> Option<String>,
        mut volumes: Volumes,
    ) -> io::Result<Self> {
        let mut pool = Self::worktree(env, "install")?;
        volumes.wait_for_host_load = false;
        volumes.undeclared = Claim::Exclusive;
        pool.volumes = volumes;
        Ok(pool)
    }

    fn worktree(env: &dyn Fn(&str) -> Option<String>, name: &str) -> io::Result<Self> {
        let heavy = pool_dir(env);
        let mut pool = Self::new(heavy.join(name), cores())?;
        pool.switch = heavy;
        Ok(pool)
    }

    pub fn new(dir: PathBuf, size: usize) -> io::Result<Pool> {
        fs::create_dir_all(dir.join("queue"))?;
        let cwd = std::env::current_dir().unwrap_or_else(|_| std::env::temp_dir());
        Ok(Pool {
            adaptive: false,
            switch: dir.clone(),
            dir,
            size: size.max(1),
            volumes: Volumes::of_work(&cwd, &[], &|k| std::env::var(k).ok()),
        })
    }

    pub fn admission_limited(&self) -> io::Result<bool> {
        match fs::symlink_metadata(self.switch.join("admission-off")) {
            Ok(m) if m.is_file() => Ok(false),
            Ok(_) => Err(io::Error::other("admission-off is not a regular file")),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(true),
            Err(e) => Err(e),
        }
    }

    pub fn set_admission_limited(&self, limited: bool) -> io::Result<()> {
        let _gate = self.queue_lock()?;
        if limited == self.admission_limited()? {
            return Ok(());
        }
        let marker = self.switch.join("admission-off");
        if limited {
            fs::remove_file(marker)
        } else {
            File::create_new(marker).map(drop)
        }
    }

    pub fn disks(&self) -> Vec<Disk> {
        self.volumes.read()
    }

    fn slot_path(&self, i: usize) -> PathBuf {
        self.dir.join(format!("slot.{i}"))
    }

    fn owner_path(&self, i: usize) -> PathBuf {
        self.dir.join(format!("slot.{i}.owner"))
    }

    fn queue_lock(&self) -> io::Result<File> {
        let file = open_rw(&self.dir.join("counter"))?;
        file.lock()?;
        Ok(file)
    }

    fn protected(&self) -> io::Result<u64> {
        match fs::read_to_string(self.dir.join("protected-through")) {
            Ok(text) => text.parse().map_err(io::Error::other),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(0),
            Err(e) => Err(e),
        }
    }

    fn protect(&self, through: u64) -> io::Result<()> {
        let tmp = self.dir.join("protected-through.tmp");
        fs::write(&tmp, through.to_string())?;
        fs::rename(tmp, self.dir.join("protected-through"))
    }

    fn enqueue(&self, release: bool) -> io::Result<Ticket> {
        let mut counter = self.queue_lock()?;
        let mut text = String::new();
        counter.read_to_string(&mut text)?;
        // A legacy writer could die after truncating its counter.
        let live = self.live_tickets(None)?;
        let last = live.last().map_or(0, |t| t.number);
        let number = text
            .trim()
            .parse::<u64>()
            .unwrap_or(0)
            .max(last)
            .max(self.protected()?)
            .checked_add(1)
            .ok_or_else(|| io::Error::other("heavy ticket numbers exhausted"))?;
        counter.seek(SeekFrom::Start(0))?;
        write!(counter, "{number}")?;
        let name = format!("{number:020}.{}", std::process::id());
        let dir = self.dir.join("queue");
        let tmp = dir.join(format!("{name}.tmp"));
        let mut file = open_rw(&tmp)?;
        file.lock()?;
        file.set_len(0)?;
        file.write_all(if release { RELEASE } else { NORMAL })?;
        let path = dir.join(name);
        fs::rename(tmp, &path)?;
        Ok(Ticket {
            number,
            path,
            _lock: file,
        })
    }

    /// Live tickets in arrival order. An unreadable queue cannot grant admission.
    fn live_tickets(&self, own: Option<&Path>) -> io::Result<Vec<Turn>> {
        let entries = fs::read_dir(self.dir.join("queue"))?;
        let mut live = Vec::new();
        for entry in entries {
            let entry = entry?;
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.ends_with(".tmp") {
                let old = entry
                    .metadata()
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.elapsed().ok())
                    .is_some_and(|age| age > TMP_STALE);
                if old
                    && let Ok(file) = File::open(&path)
                    && try_lock(&file)?
                {
                    let _ = fs::remove_file(&path);
                }
                continue;
            }
            let Some((number, pid)) = parse_ticket(&name) else {
                continue;
            };
            let file = match File::open(&path) {
                Ok(file) => file,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            if Some(path.as_path()) != own && try_lock(&file)? {
                remove_ticket(&path);
                continue;
            }
            let len = file.metadata()?.len();
            let class = if len == NORMAL.len() as u64 {
                Class::Normal
            } else if len == RELEASE.len() as u64 {
                Class::Release
            } else {
                Class::Legacy
            };
            live.push(Turn { number, pid, class });
        }
        live.sort_unstable_by_key(|t| (t.number, t.pid));
        Ok(live)
    }

    fn ticket_path(&self, turn: &Turn) -> PathBuf {
        self.dir
            .join("queue")
            .join(format!("{:020}.{}", turn.number, turn.pid))
    }

    fn waiter(&self, turn: &Turn) -> Option<Waiter> {
        let bytes = fs::read(self.ticket_path(turn).with_added_extension("wait")).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    fn read_owner(&self, i: usize) -> Option<Owner> {
        let text = fs::read_to_string(self.owner_path(i)).ok()?;
        serde_json::from_str(&text).ok()
    }

    fn reservations(&self) -> io::Result<LiveReservations> {
        let mut occupied = 0;
        let mut totals = BTreeMap::<u64, Claim>::new();
        for i in 0..self.size {
            let slot = open_rw(&self.slot_path(i))?;
            if try_lock(&slot)? {
                continue;
            }
            let record = fs::read(self.owner_path(i)).and_then(|bytes| {
                serde_json::from_slice::<Reservations>(&bytes).map_err(io::Error::other)
            });
            let record = match record {
                Ok(record) => record,
                Err(_) if try_lock(&slot)? => continue,
                // A legacy holder, or a lease between unlink and unlock. Both stop competing on unlock.
                Err(_) => {
                    return Ok(LiveReservations {
                        occupied: occupied + 1,
                        claims: None,
                    });
                }
            };
            occupied += 1;
            for (id, claim) in record.remaining {
                let combined = match (totals.get(&id).copied(), claim) {
                    (None, c) => c,
                    (Some(Claim::Bytes(a)), Claim::Bytes(b)) => Claim::Bytes(
                        a.checked_add(b)
                            .ok_or_else(|| io::Error::other("reserved bytes overflow"))?,
                    ),
                    (Some(Claim::Unmetered), Claim::Unmetered) => Claim::Unmetered,
                    _ => Claim::Exclusive,
                };
                totals.insert(id, combined);
            }
        }
        Ok(LiveReservations {
            occupied,
            claims: Some(totals),
        })
    }

    /// Attempts one all-or-nothing claim under the queue lock.
    fn take_free(&self, held: &mut Vec<(usize, File)>, want: usize) -> io::Result<bool> {
        for i in 0..self.size {
            let file = open_rw(&self.slot_path(i))?;
            if try_lock(&file)? {
                held.push((i, file));
                if held.len() == want {
                    return Ok(true);
                }
            }
        }
        // A later release can become head. Never leave a partial --all claim in its way.
        held.clear();
        Ok(false)
    }

    /// Takes `weight` slots (clamped to the pool's size) as a normal waiter.
    /// `on_wait` is called when the slots are not free at once and again when the reason changes.
    pub fn acquire(
        &self,
        weight: usize,
        owner: Owner,
        on_wait: impl FnMut(&Waiting),
    ) -> io::Result<Lease> {
        self.acquire_unless(weight, owner, false, on_wait, &|| false)
    }

    /// `acquire` that gives up its place, with `ErrorKind::Interrupted`, once `cancelled` says so (a cancelled check
    /// that still waits never starts later).
    pub fn acquire_unless(
        &self,
        weight: usize,
        owner: Owner,
        release: bool,
        on_wait: impl FnMut(&Waiting),
        cancelled: &dyn Fn() -> bool,
    ) -> io::Result<Lease> {
        let start = Instant::now();
        self.acquire_with_poll(weight, owner, release, on_wait, cancelled, || {
            std::thread::sleep(POLL);
            start.elapsed()
        })
    }

    fn acquire_with_poll(
        &self,
        weight: usize,
        mut owner: Owner,
        release: bool,
        mut on_wait: impl FnMut(&Waiting),
        cancelled: &dyn Fn() -> bool,
        mut poll: impl FnMut() -> Duration,
    ) -> io::Result<Lease> {
        let want = weight.clamp(1, self.size);
        let started = Instant::now();
        let unrestricted = || {
            if cancelled() {
                return Err(cancelled_wait());
            }
            Ok(Lease {
                slots: Vec::new(),
                dir: PathBuf::new(),
                waited: started.elapsed(),
                acquired_at: now_ms(),
            })
        };
        if !self.admission_limited()? {
            return unrestricted();
        }
        let demand = self.volumes.demand(&self.volumes.measure(true)?)?;
        let measure = || -> io::Result<Vec<Disk>> {
            let disks = self.volumes.measure(true)?;
            for disk in &disks {
                if !disk.volume.is_some_and(|id| demand.contains_key(&id)) {
                    return Err(io::Error::other(format!(
                        "write demand unknown on {} (volume {:?}); include this volume in {WRITES_ENV}",
                        disk.path, disk.volume
                    )));
                }
            }
            Ok(disks)
        };
        let sample = || (self.volumes.pressure)(self.volumes.wait_for_host_load);
        let mut before = sample()?;
        measure()?;
        let ticket = self.enqueue(release)?;
        let mut held = Vec::new();
        let mut told = None;
        let mut published_block = false;
        loop {
            let age = poll();
            let now = sample()?;
            let gate = self.queue_lock()?;
            if !self.admission_limited()? {
                return unrestricted();
            }
            if cancelled() {
                return Err(cancelled_wait());
            }
            let mut tickets = self.live_tickets(Some(&ticket.path))?;
            let protected = self.protected()?;
            admission_order(&mut tickets, protected);
            let ahead = tickets
                .iter()
                .position(|t| t.number == ticket.number && t.pid == std::process::id())
                .ok_or_else(|| io::Error::other("heavy queue ticket disappeared"))?;
            let mut low_disk = Vec::new();
            let live = self.reservations()?;
            let mut pressure =
                now.hold(before, self.volumes.wait_for_host_load && live.occupied > 0);
            let limit = now.build_jobs();
            if self.adaptive
                && (live.occupied > 0 || limit == 0)
                && live.occupied.saturating_add(want) > limit
                && pressure.is_none()
            {
                pressure = Some(WaitReason::Slots);
            }
            before = now;
            let reserved = live.claims;
            let disks = measure()?;
            // Every predecessor must independently yield. An unpublished, corrupt or legacy ticket
            // remains a barrier. Keep the separate live-reservation exception for disjoint volumes.
            let blocked_by = tickets[..ahead].iter().find_map(|t| {
                let waiter = self.waiter(t);
                if t.class != Class::Legacy {
                    if waiter.as_ref().is_some_and(|w| w.yields_for_disk(&disks)) {
                        return None;
                    }
                    let disjoint = fs::read(self.ticket_path(t).with_added_extension("blocked"))
                        .ok()
                        .and_then(|b| serde_json::from_slice::<BTreeMap<u64, Claim>>(&b).ok())
                        .is_some_and(|older| {
                            older.keys().all(|id| !demand.contains_key(id))
                                && older.iter().any(|(id, c)| {
                                    reserved
                                        .as_ref()
                                        .and_then(|r| r.get(id))
                                        .is_some_and(|other| c.conflicts(*other))
                                })
                        });
                    if disjoint {
                        return None;
                    }
                }
                Some(waiter.map_or_else(
                    || QueueJob {
                        pid: t.pid,
                        command: "earlier job".into(),
                        run_id: None,
                    },
                    |w| w.job,
                ))
            });
            if reserved.is_none() {
                pressure = Some(WaitReason::UnknownReservation);
            }
            for mut disk in disks {
                let id = disk
                    .volume
                    .expect("admission requires an identified volume");
                let floor = if matches!(demand.get(&id), Some(Claim::Unmetered)) {
                    disk.need
                } else {
                    0
                };
                let headroom = self
                    .volumes
                    .need
                    .unwrap_or(self.volumes.danger)
                    .max(self.volumes.danger)
                    .max(floor);
                let need = match (
                    demand[&id],
                    reserved.as_ref().and_then(|r| r.get(&id)).copied(),
                ) {
                    (Claim::Bytes(n), None) => headroom.checked_add(n),
                    (Claim::Bytes(n), Some(Claim::Bytes(r))) => {
                        headroom.checked_add(n).and_then(|v| v.checked_add(r))
                    }
                    (Claim::Exclusive, None) => Some(headroom),
                    (Claim::Unmetered, None | Some(Claim::Unmetered)) => {
                        Some(disk.need.max(headroom))
                    }
                    _ => {
                        pressure = Some(WaitReason::ReservedVolume);
                        if !published_block {
                            fs::write(
                                ticket.path.with_added_extension("blocked"),
                                serde_json::to_vec(&demand)?,
                            )?;
                            published_block = true;
                        }
                        continue;
                    }
                };
                if need.is_none_or(|bytes| disk.free < bytes) {
                    disk.need = need.unwrap_or(u64::MAX);
                    low_disk.push(disk);
                }
            }
            if blocked_by.is_none() {
                if low_disk.is_empty() && pressure.is_none() {
                    if self.take_free(&mut held, want)? {
                        if cancelled() {
                            return Err(cancelled_wait());
                        }
                        let overtook = release
                            && tickets
                                .iter()
                                .skip(ahead + 1)
                                .any(|t| t.number < ticket.number);
                        owner.since = now_ms();
                        owner.weight = want;
                        let empty = BTreeMap::new();
                        let lease = Lease {
                            slots: held,
                            dir: self.dir.clone(),
                            waited: started.elapsed(),
                            acquired_at: owner.since,
                        };
                        for (index, (i, _)) in lease.slots.iter().enumerate() {
                            let remaining = if index == 0 { &demand } else { &empty };
                            fs::write(
                                self.owner_path(*i),
                                serde_json::to_vec(&SlotRecord {
                                    owner: &owner,
                                    remaining,
                                })?,
                            )?;
                        }
                        if overtook {
                            self.protect(ticket.number)?;
                        }
                        drop(ticket);
                        return Ok(lease);
                    }
                } else if !low_disk.is_empty() && !release && ticket.number > protected {
                    // Release priority must not bypass the disk fairness window.
                    self.protect(ticket.number)?;
                }
            }
            let disk_priority = !low_disk.is_empty() && age >= DISK_BYPASS_WINDOW;
            // Don't rewrite the queue and journal for every byte of free-space fluctuation.
            let reason = (
                low_disk
                    .iter()
                    .map(|d| (d.volume, d.need, d.free / (GIB / 8)))
                    .collect::<Vec<_>>(),
                ahead,
                pressure,
                blocked_by.clone(),
                disk_priority,
            );
            if told.as_ref() == Some(&reason) {
                continue;
            }
            told = Some(reason);
            let mut waiting = Waiting {
                ahead,
                holders: Vec::new(),
                low_disk,
                pressure,
                blocked_by,
            };
            let record = Waiter {
                job: QueueJob {
                    pid: owner.pid,
                    command: owner.command.clone(),
                    run_id: owner.run_id.clone(),
                },
                reason: waiting.reason(),
                low_disk: waiting.low_disk.clone(),
                blocked_by: waiting.blocked_by.clone(),
                disk_priority,
            };
            fs::write(
                ticket.path.with_added_extension("wait"),
                serde_json::to_vec(&record)?,
            )?;
            drop(gate);
            waiting.holders = self.slots().into_iter().filter_map(|s| s.owner).collect();
            on_wait(&waiting);
        }
    }

    fn slots(&self) -> Vec<SlotView> {
        (0..self.size)
            .map(|i| {
                let held = match File::open(self.slot_path(i)) {
                    Ok(file) if try_lock(&file).unwrap_or(false) => {
                        // Keep the lock through removal. A new holder cannot publish
                        // its owner between this read and the unlink.
                        if self
                            .read_owner(i)
                            .is_some_and(|o| o.pid > 0 && !crate::sys::alive(o.pid))
                        {
                            let _ = fs::remove_file(self.owner_path(i));
                        }
                        false
                    }
                    Ok(_) => true,
                    Err(_) => false,
                };
                SlotView {
                    slot: i,
                    owner: if held { self.read_owner(i) } else { None },
                    held,
                }
            })
            .collect()
    }

    pub fn status(&self) -> Status {
        let (queue, waiters) = (|| -> io::Result<_> {
            let _gate = self.queue_lock()?;
            let mut tickets = self.live_tickets(None)?;
            admission_order(&mut tickets, self.protected()?);
            let waiters = tickets.iter().filter_map(|t| self.waiter(t)).collect();
            Ok((tickets.into_iter().map(|t| t.pid).collect(), waiters))
        })()
        .unwrap_or_default();
        Status {
            dir: self.dir.display().to_string(),
            size: if self.adaptive {
                (self.volumes.pressure)(false).map_or(1, |p| p.build_jobs().min(self.size))
            } else {
                self.size
            },
            admission_limited: self.admission_limited().unwrap_or(true),
            slots: self.slots(),
            queue,
            waiters,
            disk: self.disks(),
        }
    }

    /// How long the oldest live waiter has waited (its ticket's age); 0 with nobody waiting.
    pub fn oldest_wait_ms(&self) -> u64 {
        let Ok(_gate) = self.queue_lock() else {
            return 0;
        };
        self.live_tickets(None)
            .ok()
            .and_then(|tickets| {
                let Turn { number, pid, .. } = tickets.first()?;
                fs::metadata(self.dir.join("queue").join(format!("{number:020}.{pid}"))).ok()
            })
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.elapsed().ok())
            .map_or(0, |age| age.as_millis() as u64)
    }
}

fn parse_ticket(name: &str) -> Option<(u64, u32)> {
    let (number, pid) = name.split_once('.')?;
    Some((number.parse().ok()?, pid.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};

    fn owner(command: &str) -> Owner {
        Owner {
            pid: std::process::id(),
            command: command.into(),
            cwd: String::new(),
            since: 0,
            weight: 1,
            run_id: None,
            session: None,
        }
    }

    fn temp_pool(size: usize) -> (PathBuf, Pool) {
        let dir = std::env::temp_dir().join(format!(
            "momo-heavy-test-{}-{}",
            std::process::id(),
            now_ms() ^ (size as u64) << 40 ^ rand_bits()
        ));
        let pool = synthetic_pool(&dir, size);
        (dir, pool)
    }

    fn rand_bits() -> u64 {
        use std::hash::{BuildHasher, RandomState};
        RandomState::new().hash_one(0u8)
    }

    #[test]
    fn stale_owners_require_both_a_free_slot_and_a_dead_pid() {
        let (dir, pool) = temp_pool(1);
        let slot = open_rw(&pool.slot_path(0)).unwrap();
        let path = pool.owner_path(0);
        let mut record = owner("old");
        fs::write(&path, serde_json::to_vec(&record).unwrap()).unwrap();
        assert!(!pool.slots()[0].held);
        assert!(path.exists());
        record.pid = u32::MAX;
        fs::write(&path, serde_json::to_vec(&record).unwrap()).unwrap();
        assert!(try_lock(&slot).unwrap());
        assert!(pool.slots()[0].held);
        assert!(path.exists());
        drop(slot);
        assert!(!pool.slots()[0].held);
        assert!(!path.exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn admission_setting_is_local_persistent_and_reversible() {
        let (dir, pool) = temp_pool(1);
        let (other_dir, other) = temp_pool(1);
        assert!(pool.admission_limited().unwrap());
        pool.set_admission_limited(false).unwrap();
        let reopened = Pool::new(dir.clone(), 1).unwrap();
        reopened.set_admission_limited(false).unwrap();
        assert!(!reopened.status().admission_limited);
        assert!(other.admission_limited().unwrap());
        reopened.set_admission_limited(true).unwrap();
        pool.set_admission_limited(true).unwrap();
        assert!(pool.status().admission_limited);
        fs::remove_dir_all(dir).unwrap();
        fs::remove_dir_all(other_dir).unwrap();
    }

    #[test]
    fn disabling_admission_releases_waiters_without_claiming_slots() {
        let (dir, mut pool) = temp_pool(1);
        let holder = pool.acquire(1, owner("holder"), |_| panic!()).unwrap();
        let older = pool.enqueue(false).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let lease = pool
            .acquire_unless(
                1,
                owner("queued"),
                false,
                |w| {
                    assert_eq!(w.ahead, 1);
                    pool.set_admission_limited(false).unwrap();
                },
                &|| Instant::now() >= deadline,
            )
            .unwrap();
        assert!(lease.slots().is_empty());
        assert_eq!(fs::read_dir(dir.join("queue")).unwrap().count(), 1);
        pool.volumes = pool
            .volumes
            .with_probe(Arc::new(|_| panic!("start probed disk")));
        let next = pool.acquire(1, owner("new"), |_| panic!("waited")).unwrap();
        assert!(next.slots().is_empty());
        assert_eq!(pool.slots()[0].owner.as_ref().unwrap().command, "holder");
        assert_eq!(
            pool.acquire_unless(1, owner("cancel"), false, |_| panic!(), &|| true)
                .err()
                .unwrap()
                .kind(),
            io::ErrorKind::Interrupted
        );
        drop(older);
        drop(holder);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn invalid_admission_marker_cannot_grant_admission() {
        let (dir, pool) = temp_pool(1);
        fs::create_dir(dir.join("admission-off")).unwrap();
        assert!(pool.admission_limited().is_err());
        assert!(pool.acquire(1, owner("invalid"), |_| panic!()).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn shares_logical_cpus_bounded_by_absolute_available_ram() {
        // 16-core 128 GB host with 100% free: cores bound (16 < 25).
        assert_eq!(jobs_for_memory(128 * GIB, 128 * GIB, 16), 16);
        // 16-core 128 GB host with 25% free (32 GB): cores share is 4, RAM allows 6 -> 4.
        assert_eq!(jobs_for_memory(32 * GIB, 128 * GIB, 16), 4);
        // 10-core 16 GB Mac mini at 60% free (~9.6 GB): cores share would be 6, RAM reserve caps to 1.
        assert_eq!(jobs_for_memory(96 * GIB / 10, 16 * GIB, 10), 1);
        // 10-core 32 GB Mac mini at 60% free (~19.2 GB): cores share is 6, RAM reserve (5 GB/slot) caps to 3.
        assert_eq!(jobs_for_memory(192 * GIB / 10, 32 * GIB, 10), 3);
        // Low / zero / degenerate inputs clamp to 1 under non-critical pressure.
        assert_eq!(jobs_for_memory(0, 16 * GIB, 16), 1);
        assert_eq!(jobs_for_memory(16 * GIB, 0, 16), 1);
    }

    #[test]
    fn agent_builds_share_the_remaining_cpu_and_memory() {
        let pressure = Pressure {
            jobs: 16,
            available_bytes: 96 * GIB,
            total_bytes: 128 * GIB,
            cpu: Cpu::default(),
            critical: false,
            warning: false,
            swap: 0,
        };
        assert_eq!(pressure.worker_budget(), 4);
        assert_eq!(
            Pressure {
                jobs: 6,
                ..pressure
            }
            .worker_budget(),
            2
        );
        assert_eq!(
            Pressure {
                warning: true,
                ..pressure
            }
            .worker_budget(),
            1
        );
        assert_eq!(
            Pressure {
                critical: true,
                ..pressure
            }
            .worker_budget(),
            1
        );
        let snap = BudgetSnapshot {
            jobs: 16,
            available_bytes: 96 * GIB,
            total_bytes: 128 * GIB,
            warning: false,
            critical: false,
        };
        assert_eq!(snap.worker_jobs(1), 4);
        assert_eq!(snap.worker_jobs(2), 2);
        assert_eq!(snap.worker_jobs(4), 2);
        assert_eq!(snap.worker_jobs(8), 1);
        assert_eq!(
            BudgetSnapshot {
                warning: true,
                ..snap
            }
            .worker_jobs(1),
            1
        );
    }

    #[test]
    fn windows_cpu_total_saturates_without_wrapping_or_inventing_new_load() {
        let before = WindowsCpu::from_times(10, u64::MAX - 1, 1);
        let after = WindowsCpu::from_times(10, u64::MAX, 1);
        assert_eq!(after.total, u64::MAX);
        assert!(!after.busy_since(before));
    }

    #[test]
    fn windows_cpu_counts_idle_once_in_kernel_and_holds_at_ninety_percent() {
        let before = WindowsCpu::from_times(500, 800, 400);
        // 40 more kernel ticks (including idle) plus 60 user ticks.
        let busy = |idle: u64| WindowsCpu::from_times(500 + idle, 840, 460).busy_since(before);
        assert!(!busy(11));
        assert!(busy(10));
        assert!(busy(1));
        assert!(busy(0));
        assert!(!before.busy_since(before));
        assert!(!WindowsCpu::from_times(499, 840, 460).busy_since(before));
        assert!(!WindowsCpu::from_times(500, 790, 400).busy_since(before));
    }

    #[test]
    fn host_load_only_holds_competing_heavy_work() {
        let (dir, mut pool) = temp_pool(3);
        fn busy(_: bool) -> io::Result<Pressure> {
            #[cfg(windows)]
            static SAMPLE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            #[cfg(windows)]
            let ticks = SAMPLE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Ok(Pressure {
                jobs: usize::MAX,
                available_bytes: 64 * GIB,
                total_bytes: 64 * GIB,
                critical: false,
                warning: false,
                swap: 0,
                #[cfg(unix)]
                cpu: true,
                #[cfg(windows)]
                cpu: Cpu::from_times(ticks, 4 * ticks, 6 * ticks),
            })
        }
        pool.volumes.pressure = Arc::new(busy);
        let mut first = Some(
            pool.acquire(1, owner("first"), |_| panic!("first waited"))
                .unwrap(),
        );
        let writes = BTreeMap::from([(dir.clone(), 0)]);
        let mut checkout = synthetic_pool(&dir, 3);
        checkout.volumes = Volumes::for_targets(vec![dir.clone()], Some(writes))
            .with_probe(pool.volumes.probe.clone());
        checkout.volumes.pressure = Arc::new(|load| {
            assert!(!load, "checkout sampled host load");
            busy(load)
        });
        let tree = checkout
            .acquire(1, owner("checkout"), |_| panic!("checkout waited"))
            .unwrap();
        drop(tree);
        let next = pool
            .acquire(1, owner("build"), |w| {
                assert_eq!(w.reason(), WaitReason::HostLoad);
                drop(first.take().unwrap());
            })
            .unwrap();
        assert!(first.is_none());
        drop(next);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_uncontended_checkout_still_waits_for_memory_and_disk() {
        thread_local! { static STAGE: std::cell::Cell<u8> = const { std::cell::Cell::new(0) }; }
        let (dir, mut pool) = temp_pool(1);
        pool.volumes =
            Volumes::for_targets(vec![dir.clone()], Some(BTreeMap::from([(dir.clone(), 42)])))
                .with_probe(Arc::new(|_| {
                    let free = if STAGE.get() == 1 { 0 } else { 50 * GIB };
                    Some((Some(1), free, 100 * GIB))
                }));
        pool.volumes.need = Some(GIB);
        pool.volumes.danger = GIB;
        pool.volumes.pressure = Arc::new(|load| {
            assert!(!load);
            Ok(Pressure {
                jobs: usize::MAX,
                available_bytes: 64 * GIB,
                total_bytes: 64 * GIB,
                cpu: Cpu::default(),
                critical: STAGE.get() == 0,
                warning: false,
                swap: 0,
            })
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        let lease = pool
            .acquire_unless(
                1,
                owner("checkout"),
                false,
                |wait| {
                    assert!(wait.holders.is_empty());
                    match STAGE.get() {
                        0 => assert_eq!(wait.reason(), WaitReason::CriticalMemory),
                        1 => assert_eq!(
                            wait.reason(),
                            WaitReason::Disk {
                                free: 0,
                                need: GIB + 42
                            }
                        ),
                        _ => panic!("checkout still waiting after recovery"),
                    }
                    STAGE.set(STAGE.get() + 1);
                },
                &|| Instant::now() >= deadline,
            )
            .unwrap();
        assert_eq!(STAGE.get(), 2);
        drop(lease);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn critical_memory_holds_even_the_first_request_and_recovery_admits_a_fourth() {
        thread_local! { static CRITICAL: std::cell::Cell<bool> = const { std::cell::Cell::new(true) }; }
        thread_local! { static JOBS: std::cell::Cell<usize> = const { std::cell::Cell::new(2) }; }
        let (dir, mut pool) = temp_pool(4);
        pool.adaptive = true;
        pool.volumes.pressure = Arc::new(|_| {
            Ok(Pressure {
                jobs: JOBS.get(),
                available_bytes: 32 * GIB,
                total_bytes: 64 * GIB,
                critical: CRITICAL.get(),
                warning: false,
                cpu: Cpu::default(),
                swap: 0,
            })
        });
        let mut leases = Vec::new();
        for name in ["one", "two", "three", "four"] {
            let deadline = Instant::now() + Duration::from_secs(5);
            leases.push(
                pool.acquire_unless(
                    1,
                    owner(name),
                    false,
                    |w| {
                        if name == "three" {
                            assert_eq!(w.pressure, Some(WaitReason::Slots));
                            assert_eq!(w.holders.len(), 2);
                            JOBS.set(4);
                            return;
                        }
                        assert_eq!(name, "one");
                        assert_eq!(w.pressure, Some(WaitReason::CriticalMemory));
                        assert!(w.holders.is_empty());
                        assert!(CRITICAL.replace(false));
                    },
                    &|| Instant::now() >= deadline,
                )
                .unwrap(),
            );
        }
        assert!(!CRITICAL.get());
        assert_eq!(
            pool.slots()
                .into_iter()
                .map(|slot| slot.owner.unwrap().command)
                .collect::<Vec<_>>(),
            ["one", "two", "three", "four"]
        );
        drop(leases);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_full_pool_makes_the_next_wait_until_a_slot_is_given_back() {
        let (dir, pool) = temp_pool(2);
        let a = pool.acquire(1, owner("a"), |_| panic!("a waited")).unwrap();
        let b = pool.acquire(1, owner("b"), |_| panic!("b waited")).unwrap();
        assert_ne!(a.slots(), b.slots());
        let status = pool.status();
        assert!(status.slots.iter().all(|s| s.held));
        assert_eq!(status.slots[0].owner.as_ref().unwrap().command, "a");

        let pool2 = synthetic_pool(&dir, 2);
        let waited = Arc::new(Mutex::new(None));
        let seen = waited.clone();
        let c = std::thread::spawn(move || {
            pool2
                .acquire(1, owner("c"), |w| {
                    *seen.lock().unwrap() = Some(w.holders.len());
                })
                .unwrap()
                .slots()
        });
        std::thread::sleep(Duration::from_millis(600));
        assert_eq!(*waited.lock().unwrap(), Some(2));
        let freed = a.slots();
        drop(a);
        assert_eq!(c.join().unwrap(), freed);
        drop(b);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn waiters_take_slots_in_the_order_they_came() {
        let (dir, pool) = temp_pool(1);
        let first = pool.acquire(1, owner("first"), |_| {}).unwrap();
        let order = Arc::new(Mutex::new(Vec::new()));
        let mut joins = Vec::new();
        for name in ["one", "two", "three"] {
            let dir = dir.clone();
            let order = order.clone();
            joins.push(std::thread::spawn(move || {
                let pool = synthetic_pool(&dir, 1);
                let lease = pool.acquire(1, owner(name), |_| {}).unwrap();
                order.lock().unwrap().push(name);
                std::thread::sleep(Duration::from_millis(50));
                drop(lease);
            }));
            // Each joins the queue before the next.
            std::thread::sleep(Duration::from_millis(100));
        }
        drop(first);
        for j in joins {
            j.join().unwrap();
        }
        assert_eq!(*order.lock().unwrap(), vec!["one", "two", "three"]);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_large_waiter_is_not_overtaken_by_small_ones_behind_it() {
        let (dir, pool) = temp_pool(2);
        let small = pool.acquire(1, owner("small"), |_| {}).unwrap();
        let order = Arc::new(Mutex::new(Vec::new()));
        let spawn = |name: &'static str, weight: usize| {
            let dir = dir.clone();
            let order = order.clone();
            std::thread::spawn(move || {
                let pool = synthetic_pool(&dir, 2);
                let lease = pool.acquire(weight, owner(name), |_| {}).unwrap();
                order.lock().unwrap().push((name, lease.slots().len()));
                std::thread::sleep(Duration::from_millis(50));
            })
        };
        let all = spawn("all", 2);
        std::thread::sleep(Duration::from_millis(100));
        let later = spawn("later", 1);
        // One slot is free the whole time, yet `later` waits behind `all`.
        std::thread::sleep(Duration::from_millis(600));
        assert!(order.lock().unwrap().is_empty());
        drop(small);
        all.join().unwrap();
        later.join().unwrap();
        assert_eq!(*order.lock().unwrap(), vec![("all", 2), ("later", 1)]);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn needs_a_tenth_of_the_volume_between_5_and_6_gib() {
        assert_eq!(min_free(256 * GIB), 6 * GIB);
        assert_eq!(min_free(55 * GIB), 55 * GIB / 10);
        assert_eq!(min_free(32 * GIB), 5 * GIB);
        assert_eq!(min_free(2000 * GIB), 6 * GIB);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn external_development_never_admits_a_missing_cargo_volume_as_internal() {
        let target = format!("/Volumes/momo-absent-{}/target", std::process::id());
        let work = Volumes::of_work(
            &std::env::temp_dir(),
            &["cargo".into(), "build".into()],
            &|k| (k == "CARGO_TARGET_DIR").then(|| target.clone()),
        );
        assert!(work.measure(true).is_err());
    }

    #[test]
    fn reads_the_volumes_the_work_writes_to() {
        let cwd = std::env::temp_dir();
        let outside = cwd.join(format!("momo-vol-{}", std::process::id()));
        fs::create_dir_all(&outside).unwrap();
        let argv: Vec<String> = ["bunx", "playwright", "test", "--grep", "x"]
            .iter()
            .map(|s| s.to_string())
            .chain([
                format!("--output={}/results", outside.display()),
                "./e2e/a.spec.ts".into(),
            ])
            .collect();
        let v = Volumes::of_work(&cwd, &argv, &|k| {
            matches!(k, "TMPDIR" | "TEMP").then(|| "/".to_string())
        });
        assert_eq!(v.paths[0], cwd);
        assert_eq!(v.paths[1], PathBuf::from("/"));
        assert!(v.paths.contains(&outside.join("results")));
        assert_eq!(existing(&outside.join("results")), Some(outside.clone()));
        assert!(!v.paths.iter().any(|p| p.ends_with("x")));
        let _ = fs::remove_dir_all(outside);
    }

    #[test]
    fn equal_space_is_not_volume_identity() {
        let mut volumes = Volumes::of_work(&std::env::temp_dir(), &[], &|_| None);
        volumes.paths = ["work", "temp", "cache"].map(PathBuf::from).to_vec();
        let volumes = volumes.with_probe(Arc::new(|path| {
            Some(match path.to_str()? {
                "work" => (Some(1), 100, 200),
                "temp" => (Some(2), 100, 200),
                "cache" => (Some(1), 99, 200),
                _ => return None,
            })
        }));
        let disks = volumes.read();
        assert_eq!(
            disks.iter().map(|d| d.path.as_str()).collect::<Vec<_>>(),
            ["work", "temp"]
        );
    }

    fn disk_queue(bytes: u64) -> (PathBuf, Pool, Pool, Arc<AtomicU64>) {
        let (dir, mut large) = temp_pool(1);
        let free = Arc::new(AtomicU64::new(bytes));
        let probe = free.clone();
        large.volumes = Volumes::of_work(&dir, &[], &|_| None).with_probe(Arc::new(move |_| {
            Some((Some(1), probe.load(Ordering::Relaxed), 100 * GIB))
        }));
        let mut small = synthetic_pool(&dir, 1);
        small.volumes = large
            .volumes
            .clone()
            .with_writes(BTreeMap::from([(dir.clone(), 0)]));
        (dir, large, small, free)
    }

    fn expect_wait(pool: &Pool, release: bool, check: impl Fn(&Waiting)) {
        let cancel = std::cell::Cell::new(false);
        let result = pool.acquire_with_poll(
            1,
            owner("waiting"),
            release,
            |w| {
                check(w);
                cancel.set(true);
            },
            &|| cancel.get(),
            || Duration::ZERO,
        );
        assert!(matches!(result, Err(e) if e.kind() == io::ErrorKind::Interrupted));
    }

    #[test]
    fn disk_queue_admits_fitting_checks_then_protects_the_oldest() {
        let (dir, large, small, free) = disk_queue(4 * GIB);
        let try_small = |name: &str| {
            let mut polls = 0;
            small
                .acquire_with_poll(
                    1,
                    owner(name),
                    false,
                    |_| {},
                    &|| false,
                    || {
                        polls += 1;
                        assert_eq!(polls, 1, "{name} should have started");
                        Duration::ZERO
                    },
                )
                .unwrap()
        };
        let mut tick = 0;
        let first = large
            .acquire_with_poll(
                1,
                owner("large"),
                false,
                |wait| {
                    assert_eq!(
                        wait.reason(),
                        WaitReason::Disk {
                            free: 4 * GIB,
                            need: 6 * GIB
                        }
                    );
                },
                &|| false,
                || {
                    tick += 1;
                    match tick {
                        1 => Duration::ZERO,
                        2 => {
                            drop(try_small("small one"));
                            drop(try_small("small two"));
                            Duration::from_secs(60)
                        }
                        3 => {
                            expect_wait(&small, true, |w| {
                                assert_eq!(w.ahead, 1);
                                assert!(w.description().contains("blocked by large"));
                                let status = small.status();
                                assert_eq!(status.waiters.len(), 2);
                                assert!(status.waiters[0].disk_priority);
                                assert!(status.waiters[0].to_string().contains("needs 6.0 GB"));
                                let rows = serde_json::to_value(&status).unwrap();
                                assert_eq!(rows["waiters"][0]["reason"], "disk");
                                assert_eq!(rows["waiters"][0]["need"], 6 * GIB);
                                assert_eq!(rows["waiters"][1]["blockedBy"]["command"], "large");
                            });
                            free.store(6 * GIB, Ordering::Relaxed);
                            Duration::from_secs(61)
                        }
                        _ => panic!("oldest did not start on recovery"),
                    }
                },
            )
            .unwrap();
        assert_eq!(first.slots(), [0]);
        drop(first);
        assert!(large.status().queue.is_empty());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn disk_queue_preserves_danger_slots_and_immediate_recovery() {
        let (dir, large, small, free) = disk_queue(3 * GIB - 1);
        let expect_small_wait = |expected| {
            expect_wait(&small, false, |w| assert_eq!(w.reason(), expected));
        };
        let head = large
            .acquire_with_poll(
                1,
                owner("head"),
                false,
                |_| {
                    expect_small_wait(WaitReason::Disk {
                        free: 3 * GIB - 1,
                        need: 3 * GIB,
                    });
                    free.store(3 * GIB, Ordering::Relaxed);
                    let slot = small
                        .acquire_with_poll(
                            1,
                            owner("fits"),
                            false,
                            |_| panic!("fits"),
                            &|| false,
                            || Duration::ZERO,
                        )
                        .unwrap();
                    expect_small_wait(WaitReason::Slots);
                    drop(slot);
                    free.store(6 * GIB, Ordering::Relaxed);
                    expect_small_wait(WaitReason::Queue { ahead: 1 });
                },
                &|| false,
                || Duration::ZERO,
            )
            .unwrap();
        drop(head);
        assert!(fs::read_dir(dir.join("queue")).unwrap().next().is_none());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn new_heavy_work_waits_while_the_disk_is_low_and_says_why() {
        let (dir, pool) = temp_pool(1);
        let free = Arc::new(AtomicU64::new(5 * GIB));
        let probe_free = free.clone();
        let pool = Pool {
            volumes: pool.volumes.with_probe(Arc::new(move |_| {
                Some((Some(1), probe_free.load(Ordering::Relaxed), 100 * GIB))
            })),
            ..pool
        };
        let status = pool.status();
        assert!(status.disk[0].low());
        assert_eq!(status.disk[0].need, 10 * GIB);
        let said = Arc::new(Mutex::new(Vec::new()));
        let said2 = said.clone();
        let waiter = std::thread::spawn(move || {
            pool.acquire(1, owner("w"), |w| {
                said2.lock().unwrap().push(w.low_disk.len())
            })
            .unwrap()
            .slots()
        });
        std::thread::sleep(Duration::from_millis(600));
        assert!(
            !waiter.is_finished(),
            "a free slot is not taken while the disk is low"
        );
        free.store(50 * GIB, Ordering::Relaxed);
        assert_eq!(waiter.join().unwrap(), vec![0]);
        assert_eq!(said.lock().unwrap()[0], 1);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn small_writes_fit_below_the_old_floor_and_competing_reservations_wait_for_release() {
        let (dir, mut pool) = temp_pool(2);
        pool.volumes.need = None;
        pool.volumes = pool
            .volumes
            .with_probe(Arc::new(|_| Some((Some(1), 14 * GIB, 500 * GIB))));
        pool.volumes = pool
            .volumes
            .with_writes(BTreeMap::from([(dir.clone(), 8 * GIB)]));
        let mut holder = Some(
            pool.acquire(1, owner("first"), |_| panic!("first should fit"))
                .unwrap(),
        );
        pool.volumes = pool
            .volumes
            .with_writes(BTreeMap::from([(dir.clone(), 4 * GIB)]));
        let next = pool
            .acquire(1, owner("second"), |w| {
                assert_eq!(w.low_disk[0].need, 15 * GIB);
                drop(holder.take().expect("one wait before release"));
            })
            .unwrap();
        assert!(holder.is_none());
        drop(next);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_unknown_command_waits_for_the_legacy_floor() {
        use std::sync::atomic::AtomicBool;

        let (dir, mut pool) = temp_pool(1);
        let low = Arc::new(AtomicBool::new(true));
        let disk = low.clone();
        let probe: Probe = Arc::new(move |_| {
            let free = if disk.load(Ordering::Relaxed) { 5 } else { 7 };
            Some((Some(1), free * GIB, 100 * GIB))
        });
        pool.volumes = Volumes::of_work(&dir, &["opaque-tool".into()], &|_| None).with_probe(probe);
        let lease = pool
            .acquire(1, owner("opaque"), |w| {
                assert_eq!(w.low_disk[0].need, 6 * GIB);
                low.store(false, Ordering::Relaxed);
            })
            .unwrap();
        assert!(!low.load(Ordering::Relaxed));
        drop(lease);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn first_use_bootstrap_excludes_a_writer() {
        let (dir, mut pool) = temp_pool(2);
        let probe = pool.volumes.probe.clone();
        pool.volumes = Volumes::of_work(&dir, &["bun".into(), "install".into()], &|k| {
            (k == "BUN_INSTALL_CACHE_DIR").then(|| dir.join("cache").display().to_string())
        })
        .with_probe(probe);
        assert!(pool.volumes.paths.contains(&dir.join("cache")));
        let mut holder = Some(pool.acquire(1, owner("bootstrap"), |_| panic!()).unwrap());
        pool.volumes = pool
            .volumes
            .with_writes(BTreeMap::from([(dir.clone(), 1024)]));
        let next = pool
            .acquire(1, owner("small"), |w| {
                assert_eq!(w.pressure, Some(WaitReason::ReservedVolume));
                let mut other = synthetic_pool(&dir, 2);
                other.volumes = other
                    .volumes
                    .with_probe(Arc::new(|_| Some((Some(2), 50 * GIB, 100 * GIB))));
                let independent = other
                    .acquire(1, owner("other volume"), |_| {
                        panic!("blocked by a different volume")
                    })
                    .unwrap();
                drop(independent);
                drop(holder.take().unwrap());
            })
            .unwrap();
        assert!(holder.is_none());
        drop(next);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn warning_clamps_slots_to_one_critical_to_zero_and_growing_swap_holds() {
        let base = Pressure {
            jobs: 6,
            available_bytes: 32 * GIB,
            total_bytes: 64 * GIB,
            cpu: Cpu::default(),
            critical: false,
            warning: false,
            swap: 9,
        };
        assert_eq!(base.build_jobs(), 6);
        let warn = Pressure {
            warning: true,
            ..base
        };
        assert_eq!(warn.build_jobs(), 1);
        assert_eq!(
            Pressure {
                critical: true,
                ..warn
            }
            .build_jobs(),
            0
        );
        assert_eq!(warn.hold(warn, true), None);
        assert_eq!(
            Pressure { swap: 10, ..warn }.hold(warn, false),
            Some(WaitReason::GrowingSwap)
        );
        let busy = Pressure {
            #[cfg(unix)]
            cpu: true,
            #[cfg(windows)]
            cpu: Cpu { idle: 0, total: 1 },
            ..warn
        };
        assert_eq!(busy.hold(warn, false), None);
        assert_eq!(busy.hold(warn, true), Some(WaitReason::HostLoad));
        assert_eq!(
            Pressure {
                critical: true,
                ..warn
            }
            .hold(warn, false),
            Some(WaitReason::CriticalMemory)
        );
    }

    #[test]
    fn adaptive_pool_limits_to_one_on_warn_and_zero_on_critical() {
        use std::sync::atomic::AtomicBool;
        let (dir, mut pool) = temp_pool(4);
        pool.adaptive = true;
        let warning = Arc::new(AtomicBool::new(true));
        let critical = Arc::new(AtomicBool::new(false));
        let (w_flag, c_flag) = (warning.clone(), critical.clone());
        pool.volumes.pressure = Arc::new(move |_| {
            Ok(Pressure {
                jobs: 4,
                available_bytes: 20 * GIB,
                total_bytes: 32 * GIB,
                cpu: Cpu::default(),
                warning: w_flag.load(Ordering::Relaxed),
                critical: c_flag.load(Ordering::Relaxed),
                swap: 0,
            })
        });
        assert_eq!(pool.status().size, 1);
        let first = pool
            .acquire(1, owner("first"), |_| panic!("first should fit on warn"))
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let second = pool
            .acquire_unless(
                1,
                owner("second"),
                false,
                |wait| {
                    assert_eq!(wait.pressure, Some(WaitReason::Slots));
                    warning.store(false, Ordering::Relaxed);
                },
                &|| Instant::now() >= deadline,
            )
            .unwrap();
        drop((first, second));
        critical.store(true, Ordering::Relaxed);
        assert_eq!(pool.status().size, 0);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn light_work_is_not_held_behind_a_build_on_a_memory_warning() {
        use std::sync::atomic::AtomicBool;
        let (dir, mut heavy) = temp_pool(4);
        heavy.adaptive = true;
        let critical = Arc::new(AtomicBool::new(false));
        let flag = critical.clone();
        let warn: PressureProbe = Arc::new(move |_| {
            Ok(Pressure {
                jobs: 4,
                available_bytes: 20 * GIB,
                total_bytes: 32 * GIB,
                cpu: Cpu::default(),
                warning: true,
                critical: flag.load(Ordering::Relaxed),
                swap: 0,
            })
        });
        heavy.volumes.pressure = warn.clone();
        let build = heavy
            .acquire(1, owner("rustc"), |_| panic!("the build fits on warn"))
            .unwrap();
        let blocked = heavy.acquire_unless(1, owner("other build"), false, |_| {}, &|| true);
        assert!(blocked.is_err(), "a warning leaves the heavy pool one slot");

        let root = dir.display().to_string();
        let env = move |key: &str| (key == DIR_ENV).then(|| root.clone());
        let mut light = Pool::light(&env).unwrap();
        assert_eq!(light.dir, dir.join("light"));
        light.volumes = synthetic_pool(&light.dir, 1).volumes;
        light.volumes.pressure = warn;
        let started = Instant::now();
        let checkout = light
            .acquire(1, owner("git.worktreeAdmit"), |w| {
                panic!("a checkout waited behind the build: {:?}", w.pressure)
            })
            .unwrap();
        assert!(started.elapsed() < Duration::from_secs(5));
        drop(checkout);

        // Critical memory still holds a checkout and the subsequent install.
        critical.store(true, Ordering::Relaxed);
        let install = Pool::install(&env, light.volumes.clone()).unwrap();
        for pool in [&light, &install] {
            let reason = std::cell::Cell::new(None);
            let held = pool.acquire_unless(
                1,
                owner("worktree"),
                false,
                |w| reason.set(w.pressure),
                &|| reason.get().is_some(),
            );
            assert!(held.is_err());
            assert_eq!(reason.get(), Some(WaitReason::CriticalMemory));
        }

        // The machine pool's switch turns light admission off too.
        heavy.set_admission_limited(false).unwrap();
        assert!(!light.admission_limited().unwrap());
        assert!(!install.admission_limited().unwrap());
        drop(build);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_managed_install_overlaps_a_build_and_checkout_but_reserves_its_cache_volumes() {
        let (dir, mut heavy) = temp_pool(1);
        let env = |key: &str| match key {
            DIR_ENV => Some(dir.display().to_string()),
            "BUN_INSTALL_CACHE_DIR" => Some(dir.join("bun").display().to_string()),
            "electron_config_cache" => Some(dir.join("electron").display().to_string()),
            _ => None,
        };
        let probe = heavy.volumes.probe.clone();
        heavy.volumes = Volumes::of_work(&dir, &["cargo".into(), "test".into()], &env)
            .with_probe(probe.clone());
        let build = heavy.acquire(1, owner("cargo test"), |_| panic!()).unwrap();
        let argv = ["bun".into(), "run".into(), "worktree:install".into()];
        let volumes = Volumes::of_work(&dir, &argv, &env).with_probe(probe);
        let install = Pool::install(&env, volumes).unwrap();
        assert!(install.volumes.paths.contains(&dir.join("bun")));
        assert!(install.volumes.paths.contains(&dir.join("electron")));
        assert!(!install.volumes.wait_for_host_load);
        let mut first = Some(
            install
                .acquire(1, owner("install"), |_| panic!("waited for cargo"))
                .unwrap(),
        );
        let mut light = Pool::light(&env).unwrap();
        light.volumes = synthetic_pool(&light.dir, 1).volumes;
        let checkout = light
            .acquire(1, owner("checkout"), |_| panic!("waited for install"))
            .unwrap();
        let second = install
            .acquire(1, owner("another install"), |waiting| {
                assert_eq!(waiting.pressure, Some(WaitReason::ReservedVolume));
                drop(first.take().unwrap());
            })
            .unwrap();
        assert!(first.is_none());
        drop((build, checkout, second));
        fs::remove_dir_all(dir).unwrap();
    }

    const WORKER_DIR: &str = "MOMO_TEST_QUEUE_WORKER_DIR";

    fn synthetic_pool(dir: &Path, size: usize) -> Pool {
        let mut pool = Pool::new(dir.to_owned(), size).unwrap();
        pool.volumes.paths = vec![dir.to_owned()];
        pool.volumes.need = Some(10 * GIB);
        pool.volumes.claims = Ok(Some(BTreeMap::from([(dir.to_owned(), 0)])));
        pool.volumes = pool
            .volumes
            .with_probe(Arc::new(|_| Some((Some(1), 50 * GIB, 100 * GIB))));
        pool
    }

    fn queue_worker(dir: &Path) {
        let pool = synthetic_pool(dir, 2);
        let release = std::env::var("MOMO_TEST_QUEUE_CLASS").unwrap() == "release";
        let weight = std::env::var("MOMO_TEST_QUEUE_WEIGHT")
            .unwrap()
            .parse()
            .unwrap();
        let cancel = dir.join(format!("cancel-{}", std::process::id()));
        let mut told = false;
        match pool.acquire_unless(
            weight,
            owner("worker"),
            release,
            |_| {
                if !told {
                    println!("queue-worker:waiting");
                    told = true;
                }
            },
            &|| cancel.exists(),
        ) {
            Ok(_lease) => {
                println!("queue-worker:held");
                io::copy(&mut io::stdin().lock(), &mut io::sink()).unwrap();
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => println!("queue-worker:cancelled"),
            Err(e) => panic!("{e}"),
        }
    }

    struct Worker {
        child: std::process::Child,
        events: std::sync::mpsc::Receiver<String>,
    }

    impl Worker {
        fn waiting(dir: &Path, class: &str, weight: usize) -> Self {
            use std::io::{BufRead, BufReader};
            use std::process::Stdio;
            let mut child = crate::sys::child_command(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "heavy::tests::release_queue_with_two_slots",
                    "--nocapture",
                ])
                .env(WORKER_DIR, dir)
                .env("MOMO_TEST_QUEUE_CLASS", class)
                .env("MOMO_TEST_QUEUE_WEIGHT", weight.to_string())
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let stdout = child.stdout.take().unwrap();
            let (tx, events) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                    if let Some((_, event)) = line.split_once("queue-worker:")
                        && tx.send(event.to_owned()).is_err()
                    {
                        break;
                    }
                }
            });
            let worker = Self { child, events };
            worker.expect("waiting");
            worker
        }

        fn expect(&self, phase: &str) {
            assert_eq!(
                self.events.recv_timeout(Duration::from_secs(30)).unwrap(),
                phase
            );
        }

        fn pid(&self) -> u32 {
            self.child.id()
        }
    }

    impl Drop for Worker {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    #[test]
    fn release_queue_with_two_slots() {
        if let Some(dir) = std::env::var_os(WORKER_DIR) {
            return queue_worker(Path::new(&dir));
        }
        let (dir, pool) = temp_pool(2);
        let a = pool.acquire(1, owner("a"), |_| panic!()).unwrap();
        let b = pool.acquire(1, owner("b"), |_| panic!()).unwrap();
        let mut normal = Worker::waiting(&dir, "normal", 2);
        drop(Worker::waiting(&dir, "release", 1)); // Dies while queued.
        let cancelled = Worker::waiting(&dir, "release", 1);
        let first = Worker::waiting(&dir, "release", 1);
        let second = Worker::waiting(&dir, "release", 1);
        assert_eq!(
            pool.status().queue,
            [cancelled.pid(), normal.pid(), first.pid(), second.pid()]
        );
        fs::write(dir.join(format!("cancel-{}", cancelled.pid())), []).unwrap();
        cancelled.expect("cancelled");
        assert_eq!(
            pool.status().queue,
            [first.pid(), normal.pid(), second.pid()]
        );

        drop(a);
        first.expect("held");
        assert_eq!(
            pool.status().slots[b.slots()[0]]
                .owner
                .as_ref()
                .unwrap()
                .command,
            "b"
        );
        let third = Worker::waiting(&dir, "release", 1);
        assert_eq!(
            pool.status().queue,
            [normal.pid(), second.pid(), third.pid()]
        );
        drop(first); // A crashed holder returns its OS lock without touching the queue.
        drop(b);
        normal.expect("held");
        assert!(
            pool.status()
                .slots
                .iter()
                .all(|s| s.owner.as_ref().unwrap().pid == normal.pid())
        );
        drop(normal.child.stdin.take());
        second.expect("held");
        third.expect("held");
        assert!(pool.status().queue.is_empty());
        drop((normal, cancelled, second, third));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_empty_legacy_ticket_is_a_fifo_barrier_until_its_lock_is_returned() {
        let (dir, pool) = temp_pool(2);
        let legacy = open_rw(&dir.join("queue/00000000000000000001.4242")).unwrap();
        legacy.lock().unwrap();
        let release = Worker::waiting(&dir, "release", 1);
        assert_eq!(pool.status().queue, [4242, release.pid()]);
        drop(legacy);
        release.expect("held");
        drop(release);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_dead_waiters_ticket_is_skipped() {
        let (dir, pool) = temp_pool(1);
        // A ticket ahead of everyone whose lock nobody holds: its waiter died.
        fs::write(dir.join("queue").join(format!("{:020}.{}", 0, 999_999)), "").unwrap();
        let lease = pool.acquire(1, owner("next"), |_| panic!("waited on a dead ticket"));
        assert!(lease.is_ok());
        assert!(fs::read_dir(dir.join("queue")).unwrap().next().is_none());
        let _ = fs::remove_dir_all(dir);
    }
}
