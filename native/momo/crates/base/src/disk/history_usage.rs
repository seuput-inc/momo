//! How much the agents' own history takes (after Orca's Codex history disk usage,
//! `src/main/codex/history/disk-usage/*` at d75eb51c, MIT; widened to every runtime Momo runs): omp's session files,
//! the Direct API journals, Claude Code's projects, Codex's sessions and archived sessions, Gemini's chats. Read only.
//!
//! Each folder is measured by the walk Disk care uses (`sizes.rs`, allocated blocks, a hard link once, links never
//! followed); a folder that is not there reads `missing` with 0 bytes.

use std::path::PathBuf;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

use super::sizes::bytes;
use crate::git::read::blocking;
use crate::server::{Call, Fault, Reply, Scope};

#[derive(Deserialize, Default, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Params {
    /// omp's session folder (`<agent dir>/sessions`), which main knows.
    #[serde(default)]
    pub omp_sessions: Option<String>,
    /// The Direct API journals; absent: the core's default ([`set_default_journals`]).
    #[serde(default)]
    pub journals: Option<String>,
    /// The home folder the CLI histories live under; absent: this process's.
    #[serde(default)]
    pub home: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Source {
    Omp,
    DirectApi,
    Claude,
    Codex,
    Gemini,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Status {
    Ok,
    Missing,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    pub source: Source,
    pub paths: Vec<String>,
    pub status: Status,
    pub bytes: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct HistoryUsage {
    pub measured_at: u64,
    pub total_bytes: u64,
    pub rows: Vec<Row>,
    pub ms: u64,
}

static DEFAULT_JOURNALS: OnceLock<fn() -> PathBuf> = OnceLock::new();

/// Installs the core's default journals folder (`agent::registry::default_profile_journal_dir`; `momo-core` does at
/// start). Unset (this crate's own tests), a folder of this process under the temp folder, as the core's tests use.
pub fn set_default_journals(folder: fn() -> PathBuf) {
    let _ = DEFAULT_JOURNALS.set(folder);
}

fn default_journals() -> PathBuf {
    DEFAULT_JOURNALS.get().map_or_else(
        || std::env::temp_dir().join(format!("momo-test-agent-journals-{}", std::process::id())),
        |folder| folder(),
    )
}

fn home_dir() -> Option<PathBuf> {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(var)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// The folders measured for each source, in the order the panel lists them.
pub fn folders(params: &Params) -> Vec<(Source, Vec<PathBuf>)> {
    let home = params.home.as_deref().map(PathBuf::from).or_else(home_dir);
    let mut sources = Vec::new();
    if let Some(sessions) = params.omp_sessions.as_deref().filter(|s| !s.is_empty()) {
        sources.push((Source::Omp, vec![PathBuf::from(sessions)]));
    }
    let journals = params
        .journals
        .as_deref()
        .filter(|s| !s.is_empty())
        .map_or_else(default_journals, PathBuf::from);
    sources.push((Source::DirectApi, vec![journals]));
    if let Some(home) = home {
        sources.push((Source::Claude, vec![home.join(".claude").join("projects")]));
        sources.push((
            Source::Codex,
            vec![
                home.join(".codex").join("sessions"),
                home.join(".codex").join("archived_sessions"),
            ],
        ));
        sources.push((Source::Gemini, vec![home.join(".gemini").join("tmp")]));
    }
    sources
}

fn measure_one(source: Source, paths: Vec<PathBuf>, scope: &Scope) -> Result<Row, Fault> {
    let mut total = 0u64;
    let mut any = false;
    for path in &paths {
        if std::fs::symlink_metadata(path).is_err() {
            continue;
        }
        any = true;
        total += bytes(None, &path.to_string_lossy(), false, scope)?.bytes;
    }
    Ok(Row {
        source,
        paths: paths
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect(),
        status: if any { Status::Ok } else { Status::Missing },
        bytes: total,
    })
}

/// Every source measured, one after another (the walk itself runs on `WALK_THREADS` threads).
pub async fn measure(params: Params, scope: &Scope) -> Result<HistoryUsage, Fault> {
    let scope = scope.clone();
    blocking(move || {
        let started = std::time::Instant::now();
        let mut rows = Vec::new();
        for (source, paths) in folders(&params) {
            rows.push(measure_one(source, paths, &scope)?);
        }
        Ok(HistoryUsage {
            measured_at: crate::clock::now_ms(),
            total_bytes: rows.iter().map(|row| row.bytes).sum(),
            rows,
            ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        })
    })
    .await?
}

/// `disk.historyUsage`.
pub(super) async fn handle(call: Call) -> Result<Reply, Fault> {
    let params: Params = call.params()?;
    Reply::json(&measure(params, &call.scope).await?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[tokio::test]
    async fn measures_each_runtime_and_reads_a_missing_one_as_missing() {
        let home = std::env::temp_dir().join(format!("momo-history-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(home.join(".claude/projects/p")).unwrap();
        fs::write(home.join(".claude/projects/p/a.jsonl"), vec![1u8; 30_000]).unwrap();
        fs::create_dir_all(home.join(".codex/archived_sessions")).unwrap();
        fs::write(
            home.join(".codex/archived_sessions/r.jsonl"),
            vec![1u8; 9_000],
        )
        .unwrap();
        let omp = home.join("omp-sessions");
        fs::create_dir_all(&omp).unwrap();
        fs::write(omp.join("s.jsonl"), vec![1u8; 4_000]).unwrap();
        let usage = measure(
            Params {
                omp_sessions: Some(omp.to_string_lossy().into_owned()),
                journals: Some(home.join("journals").to_string_lossy().into_owned()),
                home: Some(home.to_string_lossy().into_owned()),
            },
            &Scope::detached(),
        )
        .await
        .unwrap();
        let row = |source| usage.rows.iter().find(|row| row.source == source).unwrap();
        assert!(row(Source::Claude).bytes >= 30_000);
        assert_eq!(row(Source::Claude).status, Status::Ok);
        // Codex: sessions missing, archived present, still one row.
        assert_eq!(row(Source::Codex).paths.len(), 2);
        assert!(row(Source::Codex).bytes >= 9_000);
        assert!(row(Source::Omp).bytes >= 4_000);
        assert_eq!(row(Source::DirectApi).status, Status::Missing);
        assert_eq!(row(Source::Gemini).status, Status::Missing);
        assert_eq!(row(Source::Gemini).bytes, 0);
        assert_eq!(
            usage.total_bytes,
            usage.rows.iter().map(|row| row.bytes).sum::<u64>()
        );
        fs::remove_dir_all(&home).unwrap();
    }
}
