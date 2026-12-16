//! This computer's memory, for idle release (was the OS reads and their rules in `src/main/memory-sampler.ts` and, on
//! Windows, the stock helper's `process-memory.ts`): the OS's reading (`memory.reading`) and every process with its
//! parent, resident bytes and processor time (`memory.processes`). `memory.watchProcesses` adds the release facts
//! from that same listing. Main drives the watch timer; the hibernation engine tracks quiet time and selects releases.
//! When something stalls, `machine-state.ts` reads Windows' commit charge, processor and disk queues (`sys.rs`
//! `queues`, PDH), or macOS' swap (`vm.swapusage`).
//!
//! macOS reads what the TypeScript's `sysctl` and `ps -axo pid=,ppid=,rss=,time=` printed in this process
//! (`momo_checks::memory_sysctl` and `momo_checks::process_info`), with no program started on each tick of the
//! watch: `kern.memorystatus_vm_pressure_level` (1 normal, 2 warn, 4 critical: the level `memory_pressure` and the
//! kernel's jetsam act on), `kern.memorystatus_level` (the "memory free percentage" `memory_pressure` prints),
//! `hw.memsize` and `vm.swapusage`, and every process, each one this user may read counted by its `phys_footprint`
//! (`sys.rs`), not its rss. Windows has no pressure level: `GlobalMemoryStatusEx`'s available physical memory and
//! the OS memory resource notifications decide it, and the processes come from a Toolhelp32 snapshot with each one's
//! working set (`sys.rs`; no WMI, which answers "call cancelled" on a loaded machine). Any other system (the Linux
//! that runs the tests) reads `/proc/meminfo` as a fallback and runs `ps`.
//!
//! `timeoutMs` is main's (`SAMPLE_TIMEOUT_MS`): how long `ps` may run where it runs. A read that fails is a fault,
//! which main counts as no sample, never as memory being fine.

pub mod hibernate;
mod idle;
pub mod series;

use serde::{Deserialize, Serialize};

use crate::server::{Fault, Registry, Reply, Scope};

pub use momo_checks::heavy::MemoryPressure as Pressure;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Reading {
    pub total_bytes: u64,
    /// What the OS can hand out without paging: macOS `kern.memorystatus_level` % of RAM, Windows' available
    /// physical memory.
    pub available_bytes: u64,
    pub pressure: Pressure,
    #[serde(flatten, default)]
    pub machine: Machine,
}

/// What the reading says beyond memory's level; each value absent where the system has none.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Machine {
    /// Windows: the memory promised to processes, and the most that can be (RAM plus page files).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit_limit_bytes: Option<u64>,
    /// macOS: the swap in use, and its size now.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub swap_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub swap_total_bytes: Option<u64>,
    /// Windows: threads ready to run with no processor free, requests waiting on the disks, and the share of time
    /// the disks were busy since the reading before.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_queue: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disk_queue: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disk_busy_pct: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessRow {
    pub pid: u32,
    pub ppid: u32,
    /// Resident bytes; on macOS the footprint of a process this user may read (`with_footprints`), and 0 for one of
    /// another user, whose size only root reads (the setuid `ps` did).
    pub bytes: u64,
    /// Image name (`conhost.exe`), Windows only: `ps` named none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Processor time used so far, kernel and user, in ms; absent where the system would not say.
    #[serde(rename = "cpuMs", default, skip_serializing_if = "Option::is_none")]
    pub cpu_ms: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Params {
    timeout_ms: u64,
    /// `memory.watchProcesses`: provider CLI processes whose Momo `momo mcp` bridge children to name as `bridges`
    /// (`hibernate::momo_bridges`), which are no work of the session's.
    #[serde(default)]
    servers: Vec<u32>,
}

pub fn register(registry: &mut Registry) {
    momo_base::handle!(registry, "memory.reading", |call| async move {
        let params: Params = call.params()?;
        Reply::json(&reading(params.timeout_ms, call.scope).await?)
    });
    momo_base::handle!(registry, "memory.processes", |call| async move {
        let params: Params = call.params()?;
        Reply::json(&processes(params.timeout_ms, call.scope).await?)
    });
    momo_base::handle!(registry, "memory.watchProcesses", |call| async move {
        let params: Params = call.params()?;
        let rows = processes(params.timeout_ms, call.scope).await?;
        let watch = idle::WatchProcesses::new(&rows, cfg!(windows));
        if params.servers.is_empty() {
            return Reply::json(&watch);
        }
        let mut reply =
            serde_json::to_value(&watch).map_err(|e| Fault::new("internal", e.to_string()))?;
        let servers = params.servers.iter().copied().collect();
        let bridges = blocking(move || Ok(hibernate::momo_bridges(&rows, &servers))).await?;
        reply["bridges"] = serde_json::json!(bridges);
        Reply::json(&reply)
    });
    hibernate::register(registry);
    series::register(registry);
}

/// A number as `sysctl`, `ps` and `/proc/meminfo` print one: decimal digits. `Number()` also read `1e3`, `0x10`,
/// `1.5` and a sign, which none of them prints.
#[cfg(any(unix, test))]
pub fn digits<T: std::str::FromStr>(text: &str) -> Option<T> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// macOS' reading from its `sysctl` values: `level` is `kern.memorystatus_vm_pressure_level` (anything but 2 and 4 is
/// normal), `percent` `kern.memorystatus_level` up to 100 and `total_bytes` `hw.memsize` (none when 0).
#[cfg(any(target_os = "macos", test))]
fn mac_values(
    level: Option<i64>,
    percent: u64,
    total_bytes: u64,
    swap_bytes: Option<u64>,
    swap_total_bytes: Option<u64>,
) -> Option<Reading> {
    (total_bytes > 0).then(|| Reading {
        total_bytes,
        // `Math.round` of the same doubles.
        available_bytes: (total_bytes as f64 * percent.min(100) as f64 / 100.0).round() as u64,
        pressure: match level {
            Some(2) => Pressure::Warn,
            Some(4) => Pressure::Critical,
            _ => Pressure::Normal,
        },
        machine: Machine {
            swap_bytes,
            swap_total_bytes,
            ..Machine::default()
        },
    })
}

/// What `sysctl -n kern.memorystatus_vm_pressure_level kern.memorystatus_level hw.memsize vm.swapusage` prints, one
/// value a line, as `mac_values` reads it; none when one of the first three is missing. The percentage is a C `int`,
/// so it may carry a minus sign: below zero is zero. What the TypeScript read, kept to pin `reading` to it.
#[cfg(test)]
fn mac_reading(text: &str) -> Option<Reading> {
    let mut values = text.split_whitespace();
    let (level, percent, memsize) = (values.next()?, values.next()?, values.next()?);
    let total_bytes = digits::<u64>(memsize)?;
    let percent = match percent.strip_prefix('-') {
        Some(below) => digits::<u64>(below).map(|_| 0)?,
        None => digits::<u64>(percent)?,
    };
    mac_values(
        digits(level),
        percent,
        total_bytes,
        swap_bytes(text, "used"),
        swap_bytes(text, "total"),
    )
}

/// One amount of `vm.swapusage` (`total = 2048.00M  used = 1250.50M  free = 797.50M  (encrypted)`) in bytes; none
/// when the line does not name it.
#[cfg(test)]
fn swap_bytes(text: &str, name: &str) -> Option<u64> {
    let mut words = text.split_whitespace().skip_while(|word| *word != name);
    let (_, equals, amount) = (words.next()?, words.next()?, words.next()?);
    let (number, unit) = [('K', 1_u64 << 10), ('M', 1 << 20), ('G', 1 << 30)]
        .into_iter()
        .find_map(|(suffix, unit)| Some((amount.strip_suffix(suffix)?, unit)))?;
    let plain = !number.is_empty()
        && number
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte == b'.');
    if equals != "=" || !plain {
        return None;
    }
    Some((number.parse::<f64>().ok()? * unit as f64).round() as u64)
}

/// Historical fraction-based readings for the Linux test host.
#[cfg(any(all(unix, not(target_os = "macos")), test))]
fn share_reading(total_kb: u64, free_kb: u64) -> Option<Reading> {
    if total_kb == 0 {
        return None;
    }
    let share = free_kb as f64 / total_kb as f64;
    Some(Reading {
        total_bytes: total_kb.saturating_mul(1024),
        available_bytes: free_kb.saturating_mul(1024),
        pressure: if share < 0.05 {
            Pressure::Critical
        } else if share < 0.1 {
            Pressure::Warn
        } else {
            Pressure::Normal
        },
        machine: Machine::default(),
    })
}

/// Processor time as `ps` prints it: macOS `12:34.56` (minutes, seconds), procps `[1-]02:03:04` (days, hours,
/// minutes, seconds), in ms. A plain number is none of them.
#[cfg(any(all(unix, not(target_os = "macos")), test))]
fn cpu_time_ms(text: &str) -> Option<u64> {
    let (days, clock) = match text.split_once('-') {
        Some((days, clock)) => (digits::<u64>(days)?, clock),
        None => (0, text),
    };
    let mut parts = clock.rsplit(':');
    let seconds = parts.next()?;
    let minutes = digits::<u64>(parts.next()?)?;
    let hours = parts.next().map_or(Some(0), digits::<u64>)?;
    let plain = !seconds.is_empty()
        && seconds
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte == b'.');
    if parts.next().is_some() || !plain {
        return None;
    }
    let whole = ((days * 24 + hours) * 60 + minutes).checked_mul(60_000)?;
    whole.checked_add((seconds.parse::<f64>().ok()? * 1000.0).round() as u64)
}

/// `ps -axo pid=,ppid=,rss=,time=` (rss in KB); a line that does not start with three numbers is no row.
#[cfg(any(all(unix, not(target_os = "macos")), test))]
fn parse_ps(text: &str) -> Vec<ProcessRow> {
    text.split('\n')
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let (pid, ppid, kb) = (fields.next()?, fields.next()?, fields.next()?);
            Some(ProcessRow {
                pid: digits(pid)?,
                ppid: digits(ppid)?,
                bytes: digits::<u64>(kb)?.checked_mul(1024)?,
                name: None,
                cpu_ms: fields.next().and_then(cpu_time_ms),
            })
        })
        .collect()
}

/// How many programs `program` started: the tests' proof that sampling on macOS starts none.
#[cfg(all(test, unix))]
pub(crate) static PROGRAM_RUNS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// Runs `bin` as `execFile` did: no shell, in main's folder with main's environment (this process has both from
/// main), its output up to `max_bytes`. A non-zero exit, a cut output and a run past `timeout_ms` are faults.
#[cfg(unix)]
pub async fn program(
    bin: &str,
    args: &[&str],
    max_bytes: usize,
    timeout_ms: u64,
    scope: Scope,
) -> Result<String, Fault> {
    use crate::run::{Exec, Opts, Runner};

    #[cfg(test)]
    PROGRAM_RUNS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let runner = Runner {
        bin: bin.to_owned(),
        args: Vec::new(),
        env: std::env::vars_os()
            .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
            .collect(),
        timeout_ms,
        max_bytes,
        ..Default::default()
    };
    let output = Exec::new(runner, scope, "memory")
        .run(".", args, Opts::default())
        .await?;
    if output.code != 0 || output.truncated {
        return Err(Fault::new(
            "memory_read",
            format!(
                "{bin} failed (exit {}): {}",
                output.code,
                output.stderr.trim()
            ),
        ));
    }
    Ok(output.text())
}

/// An OS call on tokio's blocking pool.
pub async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> std::io::Result<T> + Send + 'static,
) -> Result<T, Fault> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| Fault::new("internal", "The memory read panicked"))?
        .map_err(|error| Fault::new("memory_read", error.to_string()))
}

/// Physical memory and what of it is available, in whole KB, with the commit charge and the queues.
#[cfg(windows)]
fn physical() -> std::io::Result<(u64, u64, Machine)> {
    let memory = crate::sys::physical_memory()?;
    let queues = crate::sys::queues();
    Ok((
        memory.total / 1024,
        memory.available / 1024,
        Machine {
            commit_bytes: Some(memory.commit_limit.saturating_sub(memory.commit_available)),
            commit_limit_bytes: Some(memory.commit_limit),
            run_queue: queues.run_queue,
            disk_queue: queues.disk_queue,
            disk_busy_pct: queues.disk_busy_pct,
            ..Machine::default()
        },
    ))
}

/// `MemTotal` and `MemFree`, the two Electron's `process.getSystemMemoryInfo()` answered there.
#[cfg(all(unix, not(target_os = "macos")))]
fn physical() -> std::io::Result<(u64, u64, Machine)> {
    let text = std::fs::read_to_string("/proc/meminfo")?;
    let field = |name: &str| {
        text.lines().find_map(|line| {
            let mut fields = line.split_whitespace();
            (fields.next()? == name).then(|| digits::<u64>(fields.next()?))?
        })
    };
    let (total_kb, free_kb) = field("MemTotal:")
        .zip(field("MemFree:"))
        .ok_or_else(|| std::io::Error::other("/proc/meminfo names no MemTotal and MemFree"))?;
    Ok((total_kb, free_kb, Machine::default()))
}

/// The OS's reading now, read in this process; none when it reports no memory. One of the level, the percentage and
/// the memory size that cannot be read is a fault; the swap that cannot be read is none.
#[cfg(target_os = "macos")]
pub async fn reading(_timeout_ms: u64, _scope: Scope) -> Result<Option<Reading>, Fault> {
    let memory = blocking(momo_checks::memory_sysctl).await?;
    Ok(mac_values(
        Some(i64::from(memory.pressure_level)),
        u64::from(memory.free_percent.clamp(0, 100).unsigned_abs()),
        memory.total_bytes,
        memory.swap_used,
        memory.swap_total,
    ))
}

#[cfg(windows)]
pub async fn reading(_timeout_ms: u64, _scope: Scope) -> Result<Option<Reading>, Fault> {
    blocking(|| {
        let (total_kb, free_kb, machine) = physical()?;
        if total_kb == 0 {
            return Ok(None);
        }
        Ok(Some(Reading {
            total_bytes: total_kb.saturating_mul(1024),
            available_bytes: free_kb.saturating_mul(1024),
            pressure: momo_checks::windows_memory_pressure()?,
            machine,
        }))
    })
    .await
}

/// The OS's reading now; none when it reports no memory at all.
#[cfg(all(unix, not(target_os = "macos")))]
pub async fn reading(_timeout_ms: u64, _scope: Scope) -> Result<Option<Reading>, Fault> {
    let (total_kb, free_kb, machine) = blocking(physical).await?;
    Ok(share_reading(total_kb, free_kb).map(|reading| Reading { machine, ..reading }))
}

/// The memory of `reading`'s machine in use now, as its own monitor counts it: macOS Activity Monitor's "Memory Used"
/// (`sys::memory_in_use`; `kern.memorystatus_level` counts reclaimable pages as available, so its complement read
/// a fraction of that), Linux `MemTotal - MemAvailable` (the page cache is not in use), Windows the physical memory
/// not available. Falls back to the reading's own complement when the finer read fails; never more than the total.
pub fn in_use(reading: &Reading) -> u64 {
    #[cfg(windows)]
    {
        reading
            .total_bytes
            .saturating_sub(reading.available_bytes)
            .min(reading.total_bytes)
    }
    #[cfg(not(windows))]
    {
        #[cfg(target_os = "macos")]
        let finer = crate::sys::memory_in_use();
        #[cfg(all(unix, not(target_os = "macos")))]
        let finer = std::fs::read_to_string("/proc/meminfo")
            .ok()
            .and_then(|text| meminfo_in_use(&text));
        finer
            .unwrap_or_else(|| reading.total_bytes.saturating_sub(reading.available_bytes))
            .min(reading.total_bytes)
    }
}

/// `MemTotal - MemAvailable` of `/proc/meminfo`, in bytes; none when either is missing.
#[cfg(any(all(unix, not(target_os = "macos")), test))]
fn meminfo_in_use(text: &str) -> Option<u64> {
    let field = |name: &str| {
        text.lines().find_map(|line| {
            let mut fields = line.split_whitespace();
            (fields.next()? == name).then(|| digits::<u64>(fields.next()?))?
        })
    };
    let (total, available) = (field("MemTotal:")?, field("MemAvailable:")?);
    Some(total.saturating_sub(available).saturating_mul(1024))
}

/// The system process listing with the columns each sampler reads (macOS lists in this process, `listed`).
#[cfg(all(unix, not(target_os = "macos")))]
pub(super) async fn ps(columns: &str, timeout_ms: u64, scope: Scope) -> Result<String, Fault> {
    program(
        "/bin/ps",
        &["-axo", columns],
        8 * 1024 * 1024,
        timeout_ms,
        scope,
    )
    .await
}

/// Every process the kernel lists now (`sys::pids`) as `momo_checks::process_info` reads it, what `ps -ax` listed:
/// not the kernel's own (pid 0), which `ps` leaves out, nor one gone since. A list that cannot be read is an error. Of
/// another user's process only its parent and short name can be read (the kernel gives the rest only to root, which
/// the setuid `ps` was): it is listed with no start, size or time.
#[cfg(target_os = "macos")]
pub(super) fn listed() -> std::io::Result<Vec<(u32, momo_checks::ProcessInfo)>> {
    let pids = crate::sys::pids()
        .ok_or_else(|| std::io::Error::other("the process list cannot be read"))?;
    Ok(pids
        .into_iter()
        .filter(|&pid| pid != 0)
        .filter_map(|pid| Some((pid, momo_checks::process_info(pid)?)))
        .collect())
}

/// Every process with its parent, resident bytes (0 for another user's) and processor time, read in this process,
/// each one this user may read counted by its footprint (`with_footprints`).
#[cfg(target_os = "macos")]
async fn processes(_timeout_ms: u64, _scope: Scope) -> Result<Vec<ProcessRow>, Fault> {
    blocking(|| {
        let rows = listed()?
            .into_iter()
            .map(|(pid, process)| ProcessRow {
                pid,
                ppid: process.ppid,
                bytes: process.resident_bytes.unwrap_or(0),
                name: None,
                cpu_ms: process.cpu_ns.map(|ns| ns / 1_000_000),
            })
            .collect();
        Ok(with_footprints(rows))
    })
    .await
}

/// Every process with its parent, resident bytes and processor time.
#[cfg(all(unix, not(target_os = "macos")))]
async fn processes(timeout_ms: u64, scope: Scope) -> Result<Vec<ProcessRow>, Fault> {
    let text = ps("pid=,ppid=,rss=,time=", timeout_ms, scope).await?;
    Ok(parse_ps(&text))
}

/// macOS: each process this user may read counts its `phys_footprint` instead of its resident size. As macOS
/// compresses a process's pages its rss drops and its footprint does not: the `memory short` lines named Main's omp
/// at 136 to 486 MB in hours it held about 1.9 GB (Mac mini, 19-20 Nov 2026), so they pointed elsewhere and idle
/// release took a smaller quiet tab first. Another user's process keeps its bytes. About 1 ms for 500 processes.
#[cfg(target_os = "macos")]
fn with_footprints(mut rows: Vec<ProcessRow>) -> Vec<ProcessRow> {
    for row in &mut rows {
        if let Some(bytes) = crate::sys::footprint(row.pid) {
            row.bytes = bytes;
        }
    }
    rows
}

/// Every process with its parent, working set, processor time and image name. A process this user may not open
/// counts 0 bytes and names no time.
#[cfg(windows)]
async fn processes(_timeout_ms: u64, _scope: Scope) -> Result<Vec<ProcessRow>, Fault> {
    let entries = blocking(|| crate::sys::processes(false)).await?;
    Ok(entries
        .into_iter()
        .map(|entry| ProcessRow {
            pid: entry.pid,
            ppid: entry.parent,
            bytes: entry.working_set,
            name: Some(entry.image),
            cpu_ms: entry.cpu_ms,
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;

    /// Rows captured from the TypeScript (`parseMacSysctl`, `parsePs`, `windowsReading`) before it was deleted.
    fn captured(table: &str) -> Vec<Value> {
        let rows: Value = serde_json::from_str(include_str!("captured.json")).unwrap();
        rows[table].as_array().unwrap().clone()
    }

    fn expected<T: serde::de::DeserializeOwned>(value: &Value) -> T {
        serde_json::from_value(value.clone()).unwrap()
    }

    #[test]
    fn reads_sysctl_as_the_typescript_did() {
        for row in captured("sysctl") {
            let text = row[0].as_str().unwrap();
            assert_eq!(
                mac_reading(text),
                expected::<Option<Reading>>(&row[1]),
                "{text:?}"
            );
        }
    }

    #[test]
    fn reads_ps_as_the_typescript_did() {
        for row in captured("ps") {
            let text = row[0].as_str().unwrap();
            assert_eq!(
                parse_ps(text),
                expected::<Vec<ProcessRow>>(&row[1]),
                "{text:?}"
            );
        }
    }

    #[test]
    fn rates_the_available_share_as_the_typescript_did() {
        for row in captured("share") {
            let (total, free) = (row[0].as_u64().unwrap(), row[1].as_u64().unwrap());
            assert_eq!(
                share_reading(total, free),
                expected::<Option<Reading>>(&row[2]),
                "{total} {free}"
            );
        }
    }

    /// Linux's in use leaves the page cache out: `MemAvailable`, not `MemFree`, is what is not in use.
    #[test]
    fn linux_in_use_is_total_less_available() {
        let text = "MemTotal:       16000000 kB\nMemFree:          500000 kB\nMemAvailable:    9000000 kB\n";
        assert_eq!(meminfo_in_use(text), Some(7_000_000 * 1024));
        assert_eq!(meminfo_in_use("MemTotal: 10 kB\nMemFree: 5 kB\n"), None);
    }

    /// This machine's in use is read and lies within its memory.
    #[tokio::test]
    async fn in_use_is_within_the_machine() {
        let reading = reading(10_000, Scope::detached()).await.unwrap().unwrap();
        let used = in_use(&reading);
        assert!(
            used > 0 && used <= reading.total_bytes,
            "{used} of {reading:?}"
        );
    }

    /// The difference: `Number()` read these spellings, which neither program prints; here they are no value.
    #[test]
    fn reads_only_decimal_digits() {
        for row in captured("sysctlNumberForms") {
            assert!(!row[1].is_null(), "{row}");
            assert_eq!(mac_reading(row[0].as_str().unwrap()), None, "{row}");
        }
        for row in captured("psNumberForms") {
            assert!(!row[1].as_array().unwrap().is_empty(), "{row}");
            assert_eq!(parse_ps(row[0].as_str().unwrap()), Vec::new(), "{row}");
        }
    }

    #[test]
    fn reads_swap_as_sysctl_prints_it() {
        let swap = "total = 2048.00M  used = 1250.50M  free = 797.50M  (encrypted)";
        let machine = mac_reading(&format!("1\n80\n17179869184\n{swap}\n"))
            .unwrap()
            .machine;
        assert_eq!(machine.swap_bytes, Some(1_311_244_288));
        assert_eq!(machine.swap_total_bytes, Some(2048 << 20));
        assert_eq!(
            swap_bytes("total = 1.50G  used = 512K", "total"),
            Some(3 << 29)
        );
        assert_eq!(
            swap_bytes("total = 1.50G  used = 512K", "used"),
            Some(512 << 10)
        );
        // A reading without the line is still a reading: an older `sysctl` answer, a wording this does not know.
        for text in [
            "",
            "used 5M",
            "used = 5",
            "used = M",
            "used = 1e3M",
            "used = -5M",
        ] {
            assert_eq!(swap_bytes(text, "used"), None, "{text:?}");
        }
    }

    #[test]
    fn reads_processor_time_as_ps_prints_it() {
        for (text, ms) in [
            ("0:00.05", Some(50)),
            ("12:34.56", Some(754_560)),
            ("1234:05.00", Some(74_045_000)),
            ("01:02:03", Some(3_723_000)),
            ("2-01:02:03", Some(176_523_000)),
            ("4", None),
            ("", None),
            ("1:2:3:4", None),
            ("a:01", None),
            ("1:1e3", None),
            ("-1:02", None),
        ] {
            assert_eq!(cpu_time_ms(text), ms, "{text:?}");
        }
        let rows = parse_ps("  1  0  12  0:01.50\n2 1 34 00:00:02\n3 1 56");
        let times: Vec<_> = rows.iter().map(|row| row.cpu_ms).collect();
        assert_eq!(times, [Some(1_500), Some(2_000), None]);
    }

    #[tokio::test]
    async fn reads_this_computer() {
        let reading = reading(4_000, Scope::detached())
            .await
            .unwrap()
            .expect("this computer has memory");
        assert!(reading.total_bytes >= 1 << 30, "{reading:?}");
        assert!(
            reading.available_bytes <= reading.total_bytes,
            "{reading:?}"
        );

        let rows = processes(4_000, Scope::detached()).await.unwrap();
        let own = rows
            .iter()
            .find(|row| row.pid == std::process::id())
            .expect("this process is listed");
        assert!(own.bytes >= 1 << 20, "{own:?}");
        assert!(own.cpu_ms.is_some(), "{own:?}");
        #[cfg(unix)]
        {
            assert_eq!(own.ppid, std::os::unix::process::parent_id());
            assert_eq!(own.name, None);
        }
        #[cfg(windows)]
        {
            let image = std::env::current_exe().unwrap();
            let image = image.file_name().unwrap().to_string_lossy();
            assert!(
                own.name
                    .as_deref()
                    .is_some_and(|name| name.eq_ignore_ascii_case(&image)),
                "{own:?}"
            );
            assert!(rows.iter().any(|row| row.pid == own.ppid), "{own:?}");
            let machine = &reading.machine;
            assert!(machine.commit_limit_bytes > Some(0), "{machine:?}");
            assert!(
                machine.commit_bytes <= machine.commit_limit_bytes,
                "{machine:?}"
            );
            // The System object's counter is on every Windows, but a look PDH has no value for leaves it out (ci
            // 45794591115); the counter is kept, so a later look reads it. A computer may have no PhysicalDisk object.
            let run_queue = (0..5).fold(machine.run_queue, |queue, _| {
                queue.or_else(|| crate::sys::queues().run_queue)
            });
            assert!(run_queue.is_some_and(|queue| queue >= 0.0), "{machine:?}");
            assert!(
                machine.disk_queue.is_none_or(|queue| queue >= 0.0),
                "{machine:?}"
            );
            assert!(
                machine
                    .disk_busy_pct
                    .is_none_or(|busy| (0.0..=100.0).contains(&busy)),
                "{machine:?}"
            );
        }
    }

    /// Sampling on macOS reads the kernel in this process: neither `sysctl` nor `ps` is started (each was a fork and
    /// exec, `ps` a setuid one, on every tick of the idle-release watch).
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn samples_without_starting_a_program() {
        use std::sync::atomic::Ordering;
        let before = PROGRAM_RUNS.load(Ordering::SeqCst);
        reading(4_000, Scope::detached()).await.unwrap().unwrap();
        processes(4_000, Scope::detached()).await.unwrap();
        assert_eq!(PROGRAM_RUNS.load(Ordering::SeqCst), before);
    }

    /// The reading says what `sysctl` prints: the same memory and level, the free share and the swap within what moves
    /// between the two reads.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn reads_what_sysctl_prints() {
        let output = std::process::Command::new("/usr/sbin/sysctl")
            .args([
                "-n",
                "kern.memorystatus_vm_pressure_level",
                "kern.memorystatus_level",
                "hw.memsize",
                "vm.swapusage",
            ])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let printed = mac_reading(&String::from_utf8(output.stdout).unwrap()).unwrap();
        let read = reading(4_000, Scope::detached()).await.unwrap().unwrap();
        assert_eq!(read.total_bytes, printed.total_bytes);
        assert_eq!(read.pressure, printed.pressure);
        let near = |a: Option<u64>, b: Option<u64>, slack: u64| {
            a.zip(b).is_some_and(|(a, b)| a.abs_diff(b) <= slack)
        };
        // `kern.memorystatus_level` may move a point or two.
        assert!(
            near(
                Some(read.available_bytes),
                Some(printed.available_bytes),
                read.total_bytes / 20
            ),
            "{read:?} {printed:?}"
        );
        // `sysctl` prints swap in hundredths of a MB.
        let (read, printed) = (read.machine, printed.machine);
        assert!(
            near(read.swap_total_bytes, printed.swap_total_bytes, 1 << 20),
            "{read:?} {printed:?}"
        );
        assert!(
            near(read.swap_bytes, printed.swap_bytes, 256 << 20),
            "{read:?} {printed:?}"
        );
    }

    /// The listing says what `ps` printed of this process: its parent, its size and its processor time (in Mach time
    /// units in the kernel, converted); another user's process (root's launchd) is listed too, the kernel's own not.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn lists_what_ps_prints() {
        let busy = std::time::Instant::now();
        while busy.elapsed() < std::time::Duration::from_millis(300) {
            std::hint::black_box(busy.elapsed());
        }
        let me = std::process::id();
        let output = std::process::Command::new("/bin/ps")
            .args(["-o", "pid=,ppid=,rss=,time=", "-p", &me.to_string()])
            .output()
            .unwrap();
        let printed = parse_ps(&String::from_utf8(output.stdout).unwrap())
            .pop()
            .unwrap();
        let rows = processes(4_000, Scope::detached()).await.unwrap();
        let own = rows.iter().find(|row| row.pid == me).unwrap();
        assert_eq!(own.ppid, printed.ppid);
        assert_eq!(own.ppid, std::os::unix::process::parent_id());
        assert!(own.bytes >= 1 << 20, "{own:?}");
        // Read after `ps`, which prints hundredths of a second.
        let (time, printed_time) = (own.cpu_ms.unwrap(), printed.cpu_ms.unwrap());
        assert!(time + 10 >= printed_time, "{own:?} {printed:?}");
        let launchd = rows.iter().find(|row| row.pid == 1).unwrap();
        assert_eq!(launchd.ppid, 0, "{launchd:?}");
        assert!(rows.iter().all(|row| row.pid != 0));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn counts_a_footprint_and_keeps_the_rss_of_a_process_it_cannot_read() {
        let row = |pid, bytes| ProcessRow {
            pid,
            ppid: 0,
            bytes,
            name: None,
            cpu_ms: None,
        };
        let rows = with_footprints(vec![row(std::process::id(), 1), row(1, 7)]);
        assert!(rows[0].bytes >= 1 << 20, "{rows:?}");
        assert_eq!(rows[1].bytes, 7, "launchd is root's: {rows:?}");
    }
}
