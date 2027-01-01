//! The disk breakdown, including which roots can reuse their previous directory measurements.
use std::path::Path;

use futures_util::future::join_all;
use serde::{Deserialize, Serialize};

use super::sizes::{Work, bytes};
use crate::git::read::{blocking, resolve};
use crate::server::{Call, Fault, Reply, Scope};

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
    Reply::json(&measure(call.params()?, &call.scope).await?)
}

/// A restarted desktop can have a different set of roots even when the last
/// reading has not yet expired. Revalidate mounts before reusing that reading.
pub(super) fn current_roots(checks: bool) -> Result<Vec<(&'static str, String)>, Fault> {
    let worktrees =
        crate::paths::checked_workspaces_root(&crate::paths::momo_home()).map_err(Fault::io)?;
    let mut roots = vec![("worktrees", worktrees.to_string_lossy().into_owned())];
    if checks {
        let path = momo_checks::check::checked_checks_dir().map_err(Fault::io)?;
        roots.push(("checks", path.to_string_lossy().into_owned()));
    }
    Ok(roots)
}

pub(super) async fn desktop(
    profile: &Path,
    reading: Option<u64>,
    cwd: String,
    caches: &[super::cache_policy::Located],
    isolated: bool,
    checks: bool,
    scope: &Scope,
) -> Result<serde_json::Value, Fault> {
    use super::cache_policy::Part as Cache;
    let text = |p: std::path::PathBuf| p.to_string_lossy().into_owned();
    // A test profile names its own roots. Never walk the real agent store or workspaces
    // when a test supplied only --user-data-dir.
    let home = if isolated
        && std::env::var_os("MOMO_TEST_MOMO_HOME").is_none_or(|value| value.is_empty())
    {
        profile.to_owned()
    } else {
        crate::paths::momo_home()
    };
    let agent = if isolated
        && std::env::var_os("PI_CODING_AGENT_DIR").is_none_or(|value| value.is_empty())
    {
        home.join(".omp/agent")
    } else {
        crate::fs::path::omp_agent_dir()
    };
    let scratch = if isolated {
        Some(profile.join("scratch"))
    } else {
        let root = if cfg!(windows) {
            std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from)
        } else {
            Some(home.join(".cache"))
        };
        root.map(|root| root.join("momo/scratch"))
    };
    let worktrees = if isolated {
        crate::paths::default_workspaces_root(&home)
    } else {
        let home = home.clone();
        blocking(move || crate::paths::checked_workspaces_root(&home))
            .await?
            .map_err(Fault::io)?
    };
    let mut params = Params {
        reading,
        cwd,
        worktrees: text(worktrees),
        sessions: text(agent.join("sessions")),
        omp: text(home.join(".omp")),
        app_data: text(profile.to_owned()),
        scratch: scratch.map(text),
        checks,
        caches: caches
            .iter()
            .map(|item| Target {
                id: match item.cache.part {
                    Cache::Install => Part::BunCache,
                    Cache::Transpiler => Part::BunTranspilerCache,
                    Cache::Npm => Part::NpmCache,
                },
                path: item.dir.clone(),
            })
            .collect(),
    };
    // Only the isolated size probe may opt into fixture roots. A test must
    // never enroll these paths in cache cleanup or workspace removal.
    if isolated
        && std::env::var("MOMO_TEST_DISK_CARE_WORKTREES").as_deref() == Ok("1")
        && let Some(parent) = crate::fs::disk::real(profile)
            .await
            .and_then(|p| p.parent().map(Path::to_owned))
        && let Some(temp) = crate::fs::disk::real(std::env::temp_dir()).await
        && parent.parent() == Some(temp.as_path())
        && parent
            .file_name()
            .is_some_and(|s| s.to_string_lossy().starts_with("momo-disk-asar-"))
    {
        for (name, folder, id) in [
            ("OMP_WORKTREE_DIR", "wt", Part::Worktrees),
            ("BUN_INSTALL_CACHE_DIR", "bun-cache", Part::BunCache),
        ] {
            if let Some(path) = std::env::var_os(name)
                && let Some(real) = crate::fs::disk::real(&path).await
                && real == parent.join(folder)
            {
                if matches!(id, Part::Worktrees) {
                    params.worktrees = text(real)
                } else {
                    params.caches.push(Target {
                        id,
                        path: text(real),
                    })
                }
            }
        }
    }
    serde_json::to_value(measure(params, scope).await?.usage).map_err(Fault::internal)
}

async fn measure(params: Params, scope: &Scope) -> Result<Answer, Fault> {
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
            path: blocking(momo_checks::check::checked_checks_dir)
                .await?
                .map_err(Fault::io)?
                .to_string_lossy()
                .into_owned(),
        });
    }
    targets.extend(params.caches);

    let walks = targets.into_iter().map(|target| {
        let scope = scope.clone();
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
    Ok(Answer {
        usage: Usage {
            measured_at: crate::clock::now_ms(),
            total,
            parts,
        },
        work,
    })
}
