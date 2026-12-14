//! What a heavy command does to the disk while it runs: the volumes it writes to are read every few seconds, a person
//! and the session hear when one falls under what a new heavy command needs (with how fast it falls), and the command
//! is stopped when one falls under `DANGER`, before the disk fills and takes the system's own writes with it. Its output
//! is kept to a head and a tail (`Capped`), so a command that prints an error line in a loop cannot fill the disk
//! through it.
//!
//! Measured on 13 Nov 2026: a test whose loop printed one error line after a panic wrote 26 GB in ten minutes on a Mac
//! mini (two log files of 7-8 GB each), the system disk reached 116 MB free, Momo's own settings write failed with
//! an OS error box and another session's check died.

use std::collections::VecDeque;
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::heavy::Volumes;

const MIB: u64 = 1024 * 1024;
const GIB: u64 = 1024 * 1024 * 1024;
/// Free space under which a running heavy command is stopped: what the system still needs to write its own files.
pub const DANGER: u64 = 3 * GIB;
/// Single-tick swap surge while OS memory warning is active that pauses a heavy command before OOM/thrashing.
const SWAP_SURGE_STEP_WARN: u64 = 256 * MIB;
/// Single-tick swap surge that pauses a heavy command even before the OS warning level flips.
const SWAP_SURGE_STEP_CRITICAL: u64 = 512 * MIB;
/// Cumulative swap growth since command start while OS memory warning is active that pauses a heavy command.
const SWAP_SURGE_TOTAL_WARN: u64 = GIB;
/// How long critical memory/swap danger must persist before terminating a heavy command.
pub const MEMORY_SUSTAIN: Duration = Duration::from_secs(30);
/// How often the volumes and memory pressure are read.
const EVERY: Duration = Duration::from_secs(5);
/// How long a stopped command has between SIGTERM and SIGKILL (Windows ends the tree at once).
pub const GRACE: Duration = Duration::from_secs(10);
/// Output kept from the start of a command, and from its end, when it prints more than both.
pub const HEAD: usize = 32 * 1024 * 1024;
pub const TAIL: usize = 8 * 1024 * 1024;

/// A size as people read it: `258.1 GB`, `17 MB` under a gigabyte.
pub fn gb(bytes: u64) -> String {
    if bytes < GIB {
        format!("{} MB", bytes / (1024 * 1024))
    } else {
        format!("{:.1} GB", bytes as f64 / GIB as f64)
    }
}

/// Optional pause/resume hooks for a running heavy child process group (Unix `SIGSTOP`/`SIGCONT`; Windows leaves
/// this `None` and warns before terminating on sustained danger).
pub struct PauseControl {
    pub pause: Box<dyn FnMut() + Send>,
    pub resume: Box<dyn FnMut() + Send>,
}

/// The volumes and memory/swap watch for one running command; ends when dropped.
pub struct Watch {
    stop: Arc<AtomicBool>,
    stopped_for_disk: Arc<AtomicBool>,
    stopped_for_memory: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl Watch {
    /// `say` tells a person and the session (a line on stderr or the check's log); `stop_command` ends the command
    /// (SIGTERM, then SIGKILL after `GRACE`) on its own thread, once; without one (`heavy hold`, which does not know
    /// its holder's command) the line says to stop it.
    pub fn start(
        volumes: Volumes,
        every: Option<Duration>,
        say: impl Fn(&str) + Send + 'static,
        stop_command: Option<Box<dyn FnOnce() + Send>>,
    ) -> Watch {
        Self::start_inner(volumes, every, MEMORY_SUSTAIN, say, stop_command, None)
    }

    /// Like [`Watch::start`], also pausing and resuming a heavy child process group on critical RAM / swap surges.
    pub fn start_with_pause(
        volumes: Volumes,
        every: Option<Duration>,
        say: impl Fn(&str) + Send + 'static,
        stop_command: Option<Box<dyn FnOnce() + Send>>,
        pause_control: Option<PauseControl>,
    ) -> Watch {
        Self::start_inner(
            volumes,
            every,
            MEMORY_SUSTAIN,
            say,
            stop_command,
            pause_control,
        )
    }

    fn start_inner(
        volumes: Volumes,
        every: Option<Duration>,
        memory_sustain: Duration,
        say: impl Fn(&str) + Send + 'static,
        stop_command: Option<Box<dyn FnOnce() + Send>>,
        pause_control: Option<PauseControl>,
    ) -> Watch {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped_for_disk = Arc::new(AtomicBool::new(false));
        let stopped_for_memory = Arc::new(AtomicBool::new(false));
        let paused_flag = Arc::new(AtomicBool::new(false));
        let (stop_flag, stopped, stopped_mem, paused_out) = (
            stop.clone(),
            stopped_for_disk.clone(),
            stopped_for_memory.clone(),
            paused_flag.clone(),
        );
        let every = every.or(volumes.every).unwrap_or(EVERY);
        let begun = Instant::now();
        let first: Vec<(String, u64)> = volumes
            .read()
            .into_iter()
            .map(|d| (d.path, d.free))
            .collect();
        let mut prev_pressure = volumes.read_pressure();
        let mut start_swap = prev_pressure.map_or(0, |p| p.swap);
        let handle = std::thread::spawn(move || {
            let danger = volumes.danger;
            let mut previous: Vec<(String, u64, Instant)> =
                first.iter().map(|(p, f)| (p.clone(), *f, begun)).collect();
            let mut low: Vec<String> = Vec::new();
            let mut stop_command = stop_command;
            let mut pause_control = pause_control;
            let mut warned_danger = false;
            let mut warned_memory_danger = false;
            let mut paused = false;
            let mut danger_since: Option<Instant> = None;
            while !stop_flag.load(Ordering::Relaxed) {
                let wake = Instant::now() + every;
                while Instant::now() < wake && !stop_flag.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(100).min(every));
                }
                if stop_flag.load(Ordering::Relaxed) {
                    break;
                }
                let now = Instant::now();
                for disk in volumes.read() {
                    let before = previous.iter().find(|(p, ..)| *p == disk.path);
                    let rate = before.map_or(0.0, |(_, free, at)| {
                        let minutes = now.duration_since(*at).as_secs_f64() / 60.0;
                        if minutes > 0.0 {
                            (*free as f64 - disk.free as f64) / minutes
                        } else {
                            0.0
                        }
                    });
                    let since_start = first
                        .iter()
                        .find(|(p, _)| *p == disk.path)
                        .map_or(0, |(_, f)| f.saturating_sub(disk.free));
                    let pace = format!(
                        "falling {}/min, {} written there since the command started",
                        gb(rate.max(0.0) as u64),
                        gb(since_start)
                    );
                    if disk.free < danger && stop_command.is_none() && !warned_danger {
                        warned_danger = true;
                        say(&format!(
                            "only {} left on {} (under {}), {pace}: stop the heavy command holding this slot now",
                            gb(disk.free),
                            disk.path,
                            gb(danger)
                        ));
                    } else if disk.free < danger {
                        if let Some(stop_now) = stop_command.take() {
                            stopped.store(true, Ordering::Relaxed);
                            paused = false;
                            paused_out.store(false, Ordering::Relaxed);
                            say(&format!(
                                "stopping the command: {} left on {} (under {}), {pace}; its log and results stay",
                                gb(disk.free),
                                disk.path,
                                gb(danger)
                            ));
                            std::thread::spawn(stop_now);
                        }
                    } else if disk.low() && !low.contains(&disk.path) {
                        low.push(disk.path.clone());
                        say(&format!(
                            "disk low while running: {} free on {} (warning threshold {}), {pace}; it is stopped under {}",
                            gb(disk.free),
                            disk.path,
                            gb(disk.need),
                            gb(danger)
                        ));
                    } else if !disk.low() {
                        low.retain(|p| *p != disk.path);
                    }
                    previous.retain(|(p, ..)| *p != disk.path);
                    previous.push((disk.path, disk.free, now));
                }
                if let Some(current) = volumes.read_pressure() {
                    let prev_swap = prev_pressure.map_or(current.swap, |p| p.swap);
                    let swap_step = current.swap.saturating_sub(prev_swap);
                    let swap_total = current.swap.saturating_sub(start_swap);
                    let swap_surge = swap_step >= SWAP_SURGE_STEP_CRITICAL
                        || (current.warning
                            && (swap_step >= SWAP_SURGE_STEP_WARN
                                || swap_total >= SWAP_SURGE_TOTAL_WARN));
                    let memory_danger = current.critical || swap_surge;
                    if memory_danger {
                        let since = *danger_since.get_or_insert(now);
                        let why = if current.critical && swap_surge {
                            format!(
                                "critical memory pressure with swap surge (+{}, {} free)",
                                gb(swap_step.max(swap_total)),
                                gb(current.available_bytes)
                            )
                        } else if current.critical {
                            format!(
                                "critical memory pressure ({} free)",
                                gb(current.available_bytes)
                            )
                        } else {
                            format!(
                                "swap surge (+{} in step, +{} since start, {} free)",
                                gb(swap_step),
                                gb(swap_total),
                                gb(current.available_bytes)
                            )
                        };
                        if !paused {
                            if let Some(control) = pause_control.as_mut() {
                                (control.pause)();
                                paused = true;
                                paused_out.store(true, Ordering::Relaxed);
                                say(&format!(
                                    "pausing heavy command ({why}); will resume when memory pressure eases"
                                ));
                            } else if !warned_memory_danger {
                                warned_memory_danger = true;
                                say(&format!(
                                    "memory danger while running ({why}); will stop if pressure persists"
                                ));
                            }
                        }
                        if now.duration_since(since) >= memory_sustain {
                            if let Some(stop_now) = stop_command.take() {
                                stopped_mem.store(true, Ordering::Relaxed);
                                paused = false;
                                paused_out.store(false, Ordering::Relaxed);
                                say(&format!(
                                    "stopping the command: sustained {why} for {}s; its log and results stay",
                                    memory_sustain.as_secs()
                                ));
                                std::thread::spawn(stop_now);
                            } else if !warned_memory_danger {
                                warned_memory_danger = true;
                                say(&format!(
                                    "sustained {why}: stop the heavy command holding this slot now"
                                ));
                            }
                        }
                    } else {
                        danger_since = None;
                        warned_memory_danger = false;
                        if paused {
                            if let Some(control) = pause_control.as_mut() {
                                (control.resume)();
                            }
                            paused = false;
                            paused_out.store(false, Ordering::Relaxed);
                            start_swap = current.swap;
                            say(&format!(
                                "resuming heavy command: memory pressure eased ({} free)",
                                gb(current.available_bytes)
                            ));
                        }
                    }
                    prev_pressure = Some(current);
                }
            }
            // Never leave a paused child frozen if the watch ends before a stop took over.
            if paused
                && !stopped_mem.load(Ordering::Relaxed)
                && !stopped.load(Ordering::Relaxed)
                && let Some(control) = pause_control.as_mut()
            {
                (control.resume)();
                paused_out.store(false, Ordering::Relaxed);
            }
        });
        Watch {
            stop,
            stopped_for_disk,
            stopped_for_memory,
            paused: paused_flag,
            handle: Some(handle),
        }
    }

    pub fn stopped_for_disk(&self) -> bool {
        self.stopped_for_disk.load(Ordering::Relaxed)
    }

    pub fn stopped_for_memory(&self) -> bool {
        self.stopped_for_memory.load(Ordering::Relaxed)
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

struct CapState<W> {
    out: W,
    written: usize,
    tail: VecDeque<u8>,
    dropped: u64,
    marked: bool,
}

/// A writer that passes the first `HEAD` bytes, then keeps only the last `TAIL` and writes them with a note of what
/// was cut at `finish`. Shared by the threads that copy a command's stdout and stderr.
pub struct Capped<W: Write> {
    state: Mutex<CapState<W>>,
    head: usize,
    tail: usize,
}

impl<W: Write> Capped<W> {
    pub fn new(out: W) -> Capped<W> {
        Capped::with_limits(out, HEAD, TAIL)
    }

    pub fn with_limits(out: W, head: usize, tail: usize) -> Capped<W> {
        Capped {
            state: Mutex::new(CapState {
                out,
                written: 0,
                tail: VecDeque::new(),
                dropped: 0,
                marked: false,
            }),
            head,
            tail,
        }
    }

    pub fn write(&self, mut chunk: &[u8]) {
        let Ok(mut s) = self.state.lock() else {
            return;
        };
        if s.written < self.head {
            let n = chunk.len().min(self.head - s.written);
            let _ = s.out.write_all(&chunk[..n]);
            let _ = s.out.flush();
            s.written += n;
            chunk = &chunk[n..];
        }
        if chunk.is_empty() {
            return;
        }
        if !s.marked {
            s.marked = true;
            let note = format!(
                "\n[momo: the output passed {} MB; the rest is cut and its last {} MB are written when the command ends]\n",
                self.head / (1024 * 1024),
                self.tail / (1024 * 1024)
            );
            let _ = s.out.write_all(note.as_bytes());
            let _ = s.out.flush();
        }
        s.tail.extend(chunk);
        let over = s.tail.len().saturating_sub(self.tail);
        if over > 0 {
            s.tail.drain(..over);
            s.dropped += over as u64;
        }
    }

    /// Copies a reader through the cap until it ends.
    pub fn pump(&self, mut from: impl io::Read) {
        let mut buf = vec![0u8; 64 * 1024];
        while let Ok(n) = from.read(&mut buf) {
            if n == 0 {
                break;
            }
            self.write(&buf[..n]);
        }
    }

    /// Writes the kept tail; the bytes cut, if any.
    pub fn finish(&self) -> u64 {
        let Ok(mut s) = self.state.lock() else {
            return 0;
        };
        if s.tail.is_empty() {
            return 0;
        }
        let dropped = s.dropped;
        let note = format!("[momo: {dropped} bytes of output cut here; the last part follows]\n");
        let _ = s.out.write_all(note.as_bytes());
        let tail: Vec<u8> = s.tail.drain(..).collect();
        let _ = s.out.write_all(&tail);
        let _ = s.out.flush();
        dropped
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;

    #[test]
    fn output_past_the_cap_keeps_its_head_and_tail() {
        let capped = Capped::with_limits(Vec::new(), 10, 4);
        capped.write(b"0123456789abcdef");
        capped.write(b"ghij");
        assert_eq!(capped.finish(), 6);
        let out = String::from_utf8(capped.state.into_inner().unwrap().out).unwrap();
        assert!(out.starts_with("0123456789\n[momo: the output passed"));
        assert!(out.contains("[momo: 6 bytes of output cut here; the last part follows]\nghij"));
        let short = Capped::with_limits(Vec::new(), 10, 4);
        short.write(b"abc");
        assert_eq!(short.finish(), 0);
        assert_eq!(short.state.into_inner().unwrap().out, b"abc");
    }

    #[test]
    fn a_filling_disk_is_reported_then_stops_the_command() {
        let free = Arc::new(AtomicU64::new(100 * GIB));
        let probe_free = free.clone();
        let volumes = Volumes::of_work(&std::env::temp_dir(), &[], &|_| None).with_probe(Arc::new(
            move |_| Some((Some(1), probe_free.load(Ordering::Relaxed), 500 * GIB)),
        ));
        let said = Arc::new(Mutex::new(Vec::<String>::new()));
        let stopped = Arc::new(AtomicBool::new(false));
        let (said2, stopped2) = (said.clone(), stopped.clone());
        let watch = Watch::start(
            volumes,
            Some(Duration::from_millis(20)),
            move |line| said2.lock().unwrap().push(line.to_string()),
            Some(Box::new(move || stopped2.store(true, Ordering::Relaxed))),
        );
        let wait_for = |cond: &dyn Fn() -> bool| {
            let until = Instant::now() + Duration::from_secs(5);
            while !cond() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        free.store(5 * GIB, Ordering::Relaxed);
        wait_for(&|| !said.lock().unwrap().is_empty());
        assert!(said.lock().unwrap()[0].starts_with("disk low while running: 5.0 GB free"));
        assert!(!stopped.load(Ordering::Relaxed));
        free.store(2 * GIB, Ordering::Relaxed);
        wait_for(&|| stopped.load(Ordering::Relaxed));
        assert!(stopped.load(Ordering::Relaxed));
        assert!(watch.stopped_for_disk());
        let lines = said.lock().unwrap().clone();
        assert!(
            lines
                .iter()
                .any(|l| l.starts_with("stopping the command: 2.0 GB left"))
        );
        assert_eq!(
            lines.iter().filter(|l| l.starts_with("disk low")).count(),
            1
        );
    }

    #[test]
    fn critical_memory_pauses_then_resumes_when_pressure_eases() {
        use crate::heavy::{Cpu, Pressure};
        use std::sync::atomic::AtomicUsize;

        let critical = Arc::new(AtomicBool::new(false));
        let crit_probe = critical.clone();
        let volumes = Volumes::of_work(&std::env::temp_dir(), &[], &|_| None)
            .with_probe(Arc::new(|_| Some((Some(1), 100 * GIB, 500 * GIB))))
            .with_pressure(Arc::new(move |_| {
                let crit = crit_probe.load(Ordering::Relaxed);
                Ok(Pressure {
                    jobs: 2,
                    available_bytes: if crit { 512 * MIB } else { 12 * GIB },
                    total_bytes: 16 * GIB,
                    cpu: Cpu::default(),
                    critical: crit,
                    warning: crit,
                    swap: 0,
                })
            }));
        let pauses = Arc::new(AtomicUsize::new(0));
        let resumes = Arc::new(AtomicUsize::new(0));
        let stopped = Arc::new(AtomicBool::new(false));
        let said = Arc::new(Mutex::new(Vec::<String>::new()));
        let (p2, r2, s2, said2) = (
            pauses.clone(),
            resumes.clone(),
            stopped.clone(),
            said.clone(),
        );
        let watch = Watch::start_inner(
            volumes,
            Some(Duration::from_millis(15)),
            Duration::from_secs(10),
            move |line| said2.lock().unwrap().push(line.to_string()),
            Some(Box::new(move || s2.store(true, Ordering::Relaxed))),
            Some(PauseControl {
                pause: Box::new(move || {
                    p2.fetch_add(1, Ordering::Relaxed);
                }),
                resume: Box::new(move || {
                    r2.fetch_add(1, Ordering::Relaxed);
                }),
            }),
        );
        let wait_for = |cond: &dyn Fn() -> bool| {
            let until = Instant::now() + Duration::from_secs(5);
            while !cond() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(10));
            }
        };

        // The watch calls pause/resume first, then flips `is_paused` and says so: wait for the line, the last of the
        // three, or the test reads between them (CI run 48432968876: resumed, but no "resuming" line yet).
        let said_line = |prefix: &str| said.lock().unwrap().iter().any(|l| l.starts_with(prefix));
        critical.store(true, Ordering::Relaxed);
        wait_for(&|| said_line("pausing heavy command"));
        assert_eq!(pauses.load(Ordering::Relaxed), 1);
        assert!(watch.is_paused());
        assert!(!stopped.load(Ordering::Relaxed));

        critical.store(false, Ordering::Relaxed);
        wait_for(&|| said_line("resuming heavy command"));
        assert_eq!(resumes.load(Ordering::Relaxed), 1);
        assert!(!watch.is_paused());
        assert!(!stopped.load(Ordering::Relaxed));
        assert!(!watch.stopped_for_memory());
        let lines = said.lock().unwrap().clone();
        assert!(lines.iter().any(|l| l.starts_with("pausing heavy command")));
        assert!(
            lines
                .iter()
                .any(|l| l.starts_with("resuming heavy command"))
        );
    }

    #[test]
    fn swap_surge_pauses_and_sustained_danger_stops_the_command() {
        use crate::heavy::{Cpu, Pressure};
        use std::sync::atomic::AtomicUsize;

        let swap = Arc::new(AtomicU64::new(0));
        let warning = Arc::new(AtomicBool::new(false));
        let (swap_probe, warn_probe) = (swap.clone(), warning.clone());
        let volumes = Volumes::of_work(&std::env::temp_dir(), &[], &|_| None)
            .with_probe(Arc::new(|_| Some((Some(1), 100 * GIB, 500 * GIB))))
            .with_pressure(Arc::new(move |_| {
                Ok(Pressure {
                    jobs: 1,
                    available_bytes: 2 * GIB,
                    total_bytes: 16 * GIB,
                    cpu: Cpu::default(),
                    critical: false,
                    warning: warn_probe.load(Ordering::Relaxed),
                    swap: swap_probe.load(Ordering::Relaxed),
                })
            }));
        let pauses = Arc::new(AtomicUsize::new(0));
        let stopped = Arc::new(AtomicBool::new(false));
        let (p2, s2) = (pauses.clone(), stopped.clone());
        let watch = Watch::start_inner(
            volumes,
            Some(Duration::from_millis(15)),
            Duration::from_millis(60),
            |_| {},
            Some(Box::new(move || s2.store(true, Ordering::Relaxed))),
            Some(PauseControl {
                pause: Box::new(move || {
                    p2.fetch_add(1, Ordering::Relaxed);
                }),
                resume: Box::new(|| {}),
            }),
        );
        let wait_for = |cond: &dyn Fn() -> bool| {
            let until = Instant::now() + Duration::from_secs(5);
            while !cond() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(10));
            }
        };

        warning.store(true, Ordering::Relaxed);
        // Sustained >1 GiB cumulative swap growth under warning triggers pause then stop.
        swap.store(2 * GIB, Ordering::Relaxed);
        wait_for(&|| pauses.load(Ordering::Relaxed) >= 1);
        wait_for(&|| stopped.load(Ordering::Relaxed));
        assert!(stopped.load(Ordering::Relaxed));
        assert!(watch.stopped_for_memory());
        assert!(!watch.stopped_for_disk());
    }

    #[test]
    fn fallback_without_pause_control_warns_then_stops_on_sustained_critical() {
        use crate::heavy::{Cpu, Pressure};

        let volumes = Volumes::of_work(&std::env::temp_dir(), &[], &|_| None)
            .with_probe(Arc::new(|_| Some((Some(1), 100 * GIB, 500 * GIB))))
            .with_pressure(Arc::new(|_| {
                Ok(Pressure {
                    jobs: 1,
                    available_bytes: 256 * MIB,
                    total_bytes: 16 * GIB,
                    cpu: Cpu::default(),
                    critical: true,
                    warning: true,
                    swap: 0,
                })
            }));
        let said = Arc::new(Mutex::new(Vec::<String>::new()));
        let stopped = Arc::new(AtomicBool::new(false));
        let (said2, stopped2) = (said.clone(), stopped.clone());
        let watch = Watch::start_inner(
            volumes,
            Some(Duration::from_millis(15)),
            Duration::from_millis(60),
            move |line| said2.lock().unwrap().push(line.to_string()),
            Some(Box::new(move || stopped2.store(true, Ordering::Relaxed))),
            None,
        );
        let until = Instant::now() + Duration::from_secs(5);
        while !stopped.load(Ordering::Relaxed) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(stopped.load(Ordering::Relaxed));
        assert!(watch.stopped_for_memory());
        let lines = said.lock().unwrap().clone();
        assert!(
            lines
                .iter()
                .any(|l| l.starts_with("memory danger while running"))
        );
        assert!(lines.iter().any(|l| l.starts_with("stopping the command:")));
    }

    #[test]
    fn dropping_watch_while_paused_resumes_the_child() {
        use crate::heavy::{Cpu, Pressure};
        use std::sync::atomic::AtomicUsize;

        let volumes = Volumes::of_work(&std::env::temp_dir(), &[], &|_| None)
            .with_probe(Arc::new(|_| Some((Some(1), 100 * GIB, 500 * GIB))))
            .with_pressure(Arc::new(|_| {
                Ok(Pressure {
                    jobs: 1,
                    available_bytes: 256 * MIB,
                    total_bytes: 16 * GIB,
                    cpu: Cpu::default(),
                    critical: true,
                    warning: true,
                    swap: 0,
                })
            }));
        let pauses = Arc::new(AtomicUsize::new(0));
        let resumes = Arc::new(AtomicUsize::new(0));
        let (p2, r2) = (pauses.clone(), resumes.clone());
        let watch = Watch::start_inner(
            volumes,
            Some(Duration::from_millis(15)),
            Duration::from_secs(60),
            |_| {},
            None,
            Some(PauseControl {
                pause: Box::new(move || {
                    p2.fetch_add(1, Ordering::Relaxed);
                }),
                resume: Box::new(move || {
                    r2.fetch_add(1, Ordering::Relaxed);
                }),
            }),
        );
        let until = Instant::now() + Duration::from_secs(5);
        while pauses.load(Ordering::Relaxed) == 0 && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(watch.is_paused());
        drop(watch);
        assert_eq!(resumes.load(Ordering::Relaxed), 1);
    }

    #[cfg(unix)]
    #[test]
    fn unix_process_group_sigstop_and_sigcont_work_cleanly() {
        let mut cmd = crate::sys::child_command("sleep");
        cmd.arg("30");
        crate::sys::child_defaults(&mut cmd, true);
        let mut child = cmd.spawn().unwrap();
        let pid = child.id();
        crate::sys::signal_group(pid, libc::SIGSTOP);
        std::thread::sleep(Duration::from_millis(30));
        assert!(crate::sys::alive(pid));
        crate::sys::signal_group(pid, libc::SIGTERM);
        crate::sys::signal_group(pid, libc::SIGCONT);
        let status = child.wait().unwrap();
        assert!(!status.success());
    }
}
