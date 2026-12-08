//! The disk breakdown, including which roots can reuse their previous directory measurements.
use std::path::Path;

use futures_util::future::join_all;
use serde::{Deserialize, Serialize};

use super::sizes::{Work, bytes};
use crate::git::read::{blocking, resolve};
use crate::server::{Call, Fault, Reply};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Params {
    reading: Option<u64>,
    cwd: String,
    worktrees: String,
    sessions: String,
    omp: String,
    app_data: String,
    scratch: Option<String>,
    #[serde(default)]
    checks: bool,
    caches: Vec<Target>,
}

#[derive(Deserialize, Serialize, Clone, Copy)]
#[serde(rename_all = "camelCase")]
enum Part {
    Worktrees,
    Sessions,
    OmpLogs,
    Stats,
    AppData,
    Scratch,
    Checks,
    BunCache,
    BunTranspilerCache,
    NpmCache,
}

#[derive(Deserialize, Serialize)]
struct Target {
    id: Part,
    path: String,
}

#[derive(Serialize)]
struct Row {
    #[serde(flatten)]
    target: Target,
    bytes: u64,
    /// The worktrees part only: its largest folders (one worktree each), largest first.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    children: Vec<Child>,
}

/// How many of the worktree root's folders the breakdown names.
const WORKTREE_ROWS: usize = 12;

#[derive(Serialize)]
struct Child {
    path: String,
    bytes: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Usage {
    measured_at: u64,
    total: u64,
    parts: Vec<Row>,
}

#[derive(Serialize)]
struct Answer {
    usage: Usage,
    work: Work,
}

pub(super) async fn handle(call: Call) -> Result<Reply, Fault> {
    let params: Params = call.params()?;
    let omp_path = |name: &str| {
        Path::new(&params.omp)
            .join(name)
            .to_string_lossy()
            .into_owned()
    };
    let mut targets = Vec::with_capacity(6 + usize::from(params.checks) + params.caches.len());
    for (id, path) in [
        (Part::Worktrees, params.worktrees),
        (Part::Sessions, params.sessions),
        (Part::OmpLogs, omp_path("logs")),
        (Part::Stats, omp_path("stats.db")),
        (Part::AppData, params.app_data),
    ] {
        targets.push(Target { id, path });
    }
    if let Some(path) = params.scratch.filter(|p| !p.is_empty()) {
        targets.push(Target {
            id: Part::Scratch,
            path,
        });
    }
    if params.checks {
        targets.push(Target {
            id: Part::Checks,
            path: momo_checks::check::checks_dir()
                .to_string_lossy()
                .into_owned(),
        });
    }
    targets.extend(params.caches);

    let walks = targets.into_iter().map(|target| {
        let scope = call.scope.clone();
        let path = resolve(&params.cwd, &target.path);
        let reading = params.reading;
        blocking(move || {
            // Files rewritten in place (journals, logs, databases) cannot reuse a directory mtime.
            let reuse = matches!(
                target.id,
                Part::Worktrees | Part::BunCache | Part::BunTranspilerCache | Part::NpmCache
            );
            let walked = bytes(reading, &path, reuse, &scope)?;
            let mut count = walked.bytes;
            let mut work = walked.work;
            let mut children = Vec::new();
            if matches!(target.id, Part::Worktrees) {
                let mut folders = walked.children;
                folders.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
                folders.truncate(WORKTREE_ROWS);
                children = folders
                    .into_iter()
                    .map(|(name, bytes)| Child {
                        path: Path::new(&path).join(name).to_string_lossy().into_owned(),
                        bytes,
                    })
                    .collect();
            }
            if matches!(target.id, Part::Stats) {
                for suffix in ["-wal", "-shm"] {
                    let sidecar = bytes(reading, &format!("{path}{suffix}"), false, &scope)?;
                    count += sidecar.bytes;
                    work.lstat += sidecar.work.lstat;
                    work.readdir += sidecar.work.readdir;
                }
            }
            let row = Row {
                target,
                bytes: count,
                children,
            };
            Ok::<_, Fault>((row, work))
        })
    });
    let mut parts = Vec::with_capacity(walks.len());
    let mut total = 0;
    let mut work = Work::default();
    for result in join_all(walks).await {
        let (row, measured) = result??;
        total += row.bytes;
        work.lstat += measured.lstat;
        work.readdir += measured.readdir;
        parts.push(row);
    }
    Reply::json(&Answer {
        usage: Usage {
            measured_at: crate::clock::now_ms(),
            total,
            parts,
        },
        work,
    })
}
