//! Playwright 1.66 (lib/common/index.js, getFromCompilationCache) selects
//! this per-user directory before playwright.config.ts can redirect TMPDIR.
//! Check the real transform and the map embedded by babelTransform. A name,
//! including the uid or hash, never authorizes removal on its own.
use super::{
    Candidate, Origin, Scan, Sweep,
    entry::{self, Entry},
    plan::{self, Inspection, Layout, Plan},
};
use crate::disk::temp_sweep::hex;
use base64::{Engine, engine::general_purpose::STANDARD};
use std::{
    fs::File,
    io::Read,
    os::fd::AsRawFd,
    os::unix::fs::MetadataExt,
    path::Path,
    process::Command,
    time::{Duration, SystemTime},
};

pub(super) type Check = fn(&Path) -> Result<(), &'static str>;
pub(super) type Digest = fn(&[u8], &str) -> bool;
const IDLE: Duration = Duration::from_secs(2 * 60 * 60);
const PRESSURE_IDLE: Duration = Duration::from_secs(30 * 60);
const MAP: &str = "\n//# sourceMappingURL=data:application/json;charset=utf-8;base64,";
// Bound the memory used by a single untrusted pair.
const MAX_CODE: u64 = 32 * 1024 * 1024;

pub(super) fn discover(
    temp: &Path,
    now: SystemTime,
    pressure: bool,
    check: Check,
    scan: &mut Scan,
) {
    let path = temp.join(format!(
        "playwright-transform-cache-{}",
        crate::sys::own_uid()
    ));
    if path
        .symlink_metadata()
        .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
    {
        return;
    }
    let Some(cutoff) = now.checked_sub(if pressure { PRESSURE_IDLE } else { IDLE }) else {
        return;
    };
    let Ok(parent) = entry::directory(temp) else {
        super::skipped(&mut scan.summary, "unreadable");
        return;
    };
    scan.add(
        Candidate::discover(&parent, path, cutoff, Origin::Playwright(check)).and_then(|item| {
            check(temp)?;
            Ok(item)
        }),
    );
}

// A runner reads transforms from its checkout, not from a cwd in the cache.
// Missing/partial process information never means idle. Do not log argv.
pub(super) fn idle(temp: &Path) -> Result<(), &'static str> {
    let uid = crate::sys::own_uid();
    if temp.file_name().is_none_or(|name| name != "T")
        || temp.ancestors().nth(3) != Some(Path::new("/private/var/folders"))
        || !temp
            .symlink_metadata()
            .is_ok_and(|m| m.is_dir() && m.uid() == uid && m.mode() & 0o022 == 0)
    {
        return Err("untrusted_temp_root");
    }
    let output = Command::new("/bin/ps")
        .args(["-U", &uid.to_string(), "-xww", "-o", "pid=,command="])
        .env_clear()
        .output()
        .map_err(|_| "process_check_failed")?;
    if !output.status.success() || !output.stderr.is_empty() {
        return Err("process_check_failed");
    }
    processes_idle(&output.stdout, std::process::id())
}

fn processes_idle(output: &[u8], own: u32) -> Result<(), &'static str> {
    let mut known = false;
    for line in std::str::from_utf8(output)
        .map_err(|_| "process_check_failed")?
        .lines()
    {
        let mut words = line.split_whitespace();
        let pid = words
            .next()
            .and_then(|v| v.parse::<u32>().ok())
            .ok_or("process_check_failed")?;
        known |= pid == own;
        let mut runtime = false;
        let mut command = false;
        for arg in words {
            command = true;
            let name = arg.rsplit('/').next().unwrap_or(arg);
            runtime |= matches!(name, "node" | "nodejs" | "bun" | "npx" | "npm");
            if arg.contains("playwright-transform-cache-") {
                return Err("playwright_busy");
            }
            if arg == "@playwright/mcp"
                || arg.starts_with("@playwright/mcp@")
                || arg.ends_with("/@playwright/mcp/cli.js")
                || arg.ends_with("/.bin/playwright-mcp")
                || arg == "playwright-mcp"
            {
                // Skip the MCP executable only. Explicit test or cache
                // arguments and open files still protect the transforms.
                continue;
            }
            // A long-lived Node development server or MCP host alone is
            // unrelated. Protect test runners, scripts and explicit cache use.
            let runner = matches!(name, "playwright" | "playwright-test" | "vitest" | "jest")
                || ["/playwright/", "/@playwright/", "/vitest/", "/jest/"]
                    .iter()
                    .any(|token| arg.contains(token));
            let script = runtime
                && (name == "test"
                    || name.starts_with("--test")
                    || name.starts_with("test.")
                    || name.starts_with("spec.")
                    || [".test.", ".spec.", ".e2e.", "playwright", "vitest", "jest."]
                        .iter()
                        .any(|token| arg.contains(token)));
            if runner || script {
                return Err("playwright_busy");
            }
        }
        if !command {
            return Err("process_check_failed");
        }
    }
    known.then_some(()).ok_or("process_check_failed")
}

fn open(dir: &File, plan: &Plan) -> Result<File, &'static str> {
    let file = dir
        .try_clone()
        .and_then(|parent| Entry::in_dir(parent, &plan.name, false))
        .and_then(|entry| entry.file(false))
        .map_err(|_| "unreadable")?;
    if entry::identity(&file).ok() != Some(plan.id) {
        return Err("changed");
    }
    Ok(file)
}

pub(super) fn retire(
    candidate: &Candidate,
    parent: &File,
    check: Check,
    digest: Digest,
    report: &mut Sweep,
    go: &dyn Fn() -> bool,
) -> Result<(), &'static str> {
    let path = candidate.path();
    let name = Path::new(path.file_name().ok_or("changed")?);
    let entry = Entry::in_dir(parent.try_clone().map_err(|_| "unreadable")?, name, false)
        .map_err(|_| "unreadable")?;
    let root = entry.open_directory().map_err(|_| "changed")?;
    if entry::identity(&root).ok() != Some(candidate.id) {
        return Err("changed");
    }
    let meta = root.metadata().map_err(|_| "unreadable")?;
    if meta.uid() != crate::sys::own_uid() || meta.mode() & 0o022 != 0 {
        return Err("untrusted_cache");
    }
    let mut pending = Vec::new();
    let names = plan::children(&root).ok_or("unreadable")?;
    let total = names.len();
    for child in names {
        if !child.to_str().is_some_and(|name| hex(name, 2)) {
            report.keep("unexpected_entry");
            continue;
        }
        let mut inspection = Inspection::default();
        match inspection.inspect(
            &root,
            &path.join(child),
            candidate.cutoff,
            Layout::Shard(digest),
        ) {
            Ok(tree) => pending.push((tree, inspection.bytes)),
            Err(reason) => super::skipped(report, reason),
        }
    }
    if pending.is_empty() {
        return Ok(());
    }
    let readers = || {
        let held = super::open::files(&[root.as_raw_fd()])?;
        if held.contains(&candidate.id) || super::super::facts::processes_in(&[path]) {
            return Err("process_active_or_unknown");
        }
        check(path.parent().ok_or("changed")?)?;
        Ok((held, std::time::Instant::now()))
    };
    let (mut held, mut checked) = readers()?;
    let mut all = total == pending.len();
    for (mut tree, bytes) in pending {
        // Refresh on a long pass without launching a process per shard.
        if checked.elapsed() >= Duration::from_secs(1) {
            (held, checked) = readers()?;
        }
        if tree.in_use(&held) {
            report.keep("process_open_file");
            all = false;
            continue;
        }
        if !entry.still_names(&root).is_ok_and(|same| same) {
            return Err("changed");
        }
        if !go() {
            return Err("state_changed");
        }
        if tree.remove(&root).is_some() {
            report.add(bytes, 1);
        } else {
            all = false;
            super::skipped(report, "remove_failed");
        }
    }
    if all && entry.still_names(&root).is_ok_and(|same| same) {
        // A new shard may have appeared. Only rmdir can remove this root.
        entry
            .remove_empty_directory()
            .map_err(|_| "remove_failed")?;
    }
    Ok(())
}

pub(super) fn verify(
    dir: &File,
    shard: &str,
    items: &mut [Plan],
    digest: Digest,
) -> Result<(), &'static str> {
    // The .map is removed first. An interrupted pass can still prove the
    // remaining .js from its inline source map. Never take a lone .map.
    items.sort_unstable_by(|a, b| b.name.cmp(&a.name));
    let mut entries = items.iter();
    if items.is_empty() {
        return Err("unproven_cache");
    }
    while let Some(item) = entries.next() {
        let (script, map) = if item.name.extension().is_some_and(|ext| ext == "map") {
            let js = entries.next().ok_or("unproven_cache")?;
            if item.name.with_extension("js") != js.name {
                return Err("unproven_cache");
            }
            (js, Some(open(dir, item)?))
        } else {
            (item, None)
        };
        let Some(name) = script.name.to_str().and_then(|n| n.strip_suffix(".js")) else {
            return Err("unproven_cache");
        };
        let mut parts = name.splitn(3, '_');
        let (Some(path_hash), Some(content), Some(base)) =
            (parts.next(), parts.next(), parts.next())
        else {
            return Err("unproven_cache");
        };
        if !hex(path_hash, 10)
            || !path_hash.starts_with(shard)
            || !hex(content, 7)
            || !proven(open(dir, script)?, map, base, digest)
        {
            return Err("unproven_cache");
        }
    }
    Ok(())
}

fn proven(script: File, map: Option<File>, base: &str, digest: Digest) -> bool {
    let mut js = String::new();
    if script.take(MAX_CODE + 1).read_to_string(&mut js).is_err() || js.len() as u64 > MAX_CODE {
        return false;
    }
    let Some((header, body)) = js.split_once('\n') else {
        return false;
    };
    let Some((code, encoded)) = body.rsplit_once(MAP) else {
        return false;
    };
    if !header
        .strip_prefix("// ")
        .is_some_and(|hash| hex(hash, 40) && digest(body.as_bytes(), hash))
        || code.trim().is_empty()
    {
        return false;
    }
    let Ok(bytes) = STANDARD.decode(encoded) else {
        return false;
    };
    if let Some(map) = map {
        let mut separate = Vec::new();
        if map
            .take(bytes.len() as u64 + 1)
            .read_to_end(&mut separate)
            .is_err()
            || separate != bytes
        {
            return false;
        }
    }
    let Ok(data) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return false;
    };
    let Some(source) = data["sources"][0].as_str() else {
        return false;
    };
    let stem = Path::new(source).file_stem().and_then(|name| name.to_str());
    data["version"] == 3
        && data["mappings"].is_string()
        && data["names"].is_array()
        && data["sources"]
            .as_array()
            .is_some_and(|items| items.len() == 1)
        && data["sourcesContent"][0].is_string()
        && stem.is_some_and(|stem| {
            stem.bytes()
                .filter(|c| c.is_ascii_alphanumeric() || *c == b'_')
                .eq(base.bytes())
        })
}

#[test]
fn unverifiable_or_busy_processes_hold_transforms() {
    for listing in [&b""[..], b"21 /bin/sh", b"20", b"20 /bin/sh\n9 \xff"] {
        assert_eq!(processes_idle(listing, 20), Err("process_check_failed"));
    }
    for active in [
        "node test.js",
        "/opt/bin/node spec.js",
        "node --test",
        "node --test-concurrency=3 ./lib/foo.spec.ts",
        "node --import tsx tests/server.test.ts",
        "node /project/node_modules/jest/bin/jest.js",
        "node -e require('playwright')",
        "node /project/node_modules/@playwright/test/cli.js",
        "node /path/node_modules/@playwright/mcp/cli.js --cache=/tmp/playwright-transform-cache-501",
        "node /tmp/playwright-transform-cache-501/@playwright/mcp/cli.js",
        "node /path/node_modules/.bin/playwright-mcp --test",
        "node server.js --cache=/tmp/playwright-transform-cache-501",
        "bun ./node_modules/playwright/cli.js test",
        "vitest",
        "jest",
    ] {
        assert_eq!(
            processes_idle(format!("20 /bin/sh\n31 {active}").as_bytes(), 20),
            Err("playwright_busy")
        );
    }
    assert_eq!(processes_idle(b"20 /bin/sh\n30 /bin/zsh", 20), Ok(()));
}

#[test]
fn unrelated_node_services_allow_idle_transforms_to_expire() {
    assert_eq!(
        processes_idle(
            b"20 /bin/sh\n30 /opt/homebrew/bin/node /project/server.js\n31 nodejs node_modules/mcp/cli.js\n32 node /path/node_modules/@playwright/mcp/cli.js --headless\n33 node /path/node_modules/.bin/playwright-mcp",
            20
        ),
        Ok(())
    );
}
