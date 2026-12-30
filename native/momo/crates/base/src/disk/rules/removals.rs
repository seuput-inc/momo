//! What automatic cleanup deleted. The run history is for the settings page: it keeps `RUN_LIMIT` runs of `ROW_LIMIT`
//! rows and never saw the merged-worker pass or a finished item's worker. These rows stay (#1337).
use super::update;
use crate::disk::report_degraded;
use crate::relock::Relock;
use serde::Serialize;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Removal {
    /// Epoch ms.
    pub at: u64,
    /// The pass: `worktree-landed`, `worker-retired` or `workspace-rules`.
    pub source: &'static str,
    /// What set it off: a run's trigger (`pressure`, `hourly`), or how the worker ended (`item-done`).
    pub trigger: String,
    /// What made it disposable: `merged`, or the rule that matched.
    pub reason: String,
    pub repo: String,
    /// None: only a leftover branch went.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// HEAD of the folder, else the branch's tip: `git branch <name> <commit>` brings the branch back.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    pub folder_removed: bool,
    pub branch_removed: bool,
}

/// Rows the file does not hold yet. A full disk is what starts a pressure run, so a failed write waits for the next one.
static UNSAVED: Mutex<Vec<(PathBuf, Value)>> = Mutex::new(Vec::new());

/// Writes the row down at once. The deletion is over: a failure is reported and changes nothing.
pub fn record_removal(file: &Path, removal: &Removal) {
    match serde_json::to_value(removal) {
        Ok(row) => UNSAVED.relock().push((file.to_owned(), row)),
        Err(error) => return report_degraded("removal-record", &error.to_string()),
    }
    if let Err(error) = update(file, crate::clock::now_ms(), |_| ()) {
        report_degraded("removal-record", &error.message);
    }
}

/// The rows `file` lacks, oldest first.
pub(super) fn unsaved(file: &Path) -> Vec<Value> {
    let waiting = UNSAVED.relock();
    let mine = waiting.iter().filter(|(at, _)| at == file);
    mine.map(|(_, row)| row.clone()).collect()
}

/// `file` holds the first `count` of its waiting rows now.
pub(super) fn saved(file: &Path, mut count: usize) {
    UNSAVED.relock().retain(|(at, _)| {
        let written = count > 0 && at == file;
        count -= usize::from(written);
        !written
    });
}
