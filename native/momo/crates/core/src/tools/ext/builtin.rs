//! Runtime check and automatic update of Momo's built-in default skill packs (`ext::builtin_packs`).
//!
//! Each canonical pack listed in `<builtinDir>/builtin-packs.json` checks Momo's verified, curated pack
//! manifest (`resources/omp-builtin/<id>/<id>-manifest.json` on the configured repository branch), verifies
//! every file's SHA-256 digest, and atomically installs newer copies into `<userData>/builtin-skill-packs/<id>/`
//! without any AI review gate (Owner Policy #63) and without touching user account-folder skills (`~/.agents`,
//! `~/.claude`, `~/.omp/agent/skills`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde_json::{Value, json};

use super::super::Tools;
use super::super::spawn::off_hub;
use super::{Last, Phase, fail, finish, reload, set, set_phase};
use crate::ext::builtin_packs::{self, ActivePack, PackManifest};
use crate::ext::plan;
use crate::http::{self, Request};
use crate::setup::net::{USER_AGENT, describe, routed};

const FETCH_TIMEOUT: Duration = Duration::from_secs(30);
static STAGE_NONCE: AtomicU64 = AtomicU64::new(1);

/// Fetches one raw file over HTTP(S), routing through `mirror` (for isolated tests) and `proxy`.
pub async fn fetch_bytes(
    url: &str,
    mirror: Option<&str>,
    proxy: Option<&str>,
) -> Result<Vec<u8>, String> {
    let target = routed(url, mirror);
    let headers = [("user-agent", USER_AGENT)];
    let sent = tokio::time::timeout(
        FETCH_TIMEOUT,
        http::send(Request {
            url: &target,
            headers: &headers,
            body: None,
            proxy,
        }),
    )
    .await
    .map_err(|_| format!("{url}: timed out after {} ms", FETCH_TIMEOUT.as_millis()))?
    .map_err(|failure| format!("{url}: {}", describe(&failure)))?;
    if !(200..300).contains(&sent.status) {
        return Err(format!("{url} answered {}", sent.status));
    }
    Ok(sent.body)
}

/// Discovers active canonical built-in skill packs from `opts.builtin_dir` + `opts.user_data`.
pub fn discover_sync(builtin_dir: Option<&str>, user_data: &str) -> Vec<ActivePack> {
    let Some(dir) = builtin_dir.filter(|dir| !dir.is_empty()) else {
        return Vec::new();
    };
    let user_data = (!user_data.is_empty()).then(|| Path::new(user_data));
    builtin_packs::discover(Path::new(dir), user_data)
}

pub async fn discover_async(tools: &Tools) -> Vec<ActivePack> {
    let Some(dir) = tools.opts.builtin_dir.clone().filter(|dir| !dir.is_empty()) else {
        return Vec::new();
    };
    let user_data = tools.opts.user_data.clone();
    off_hub(move || discover_sync(Some(&dir), &user_data)).await
}

/// Checks one built-in default skill pack and automatically installs any newer verified version into
/// `<userData>/builtin-skill-packs/<id>/`.
pub async fn update_pack(tools: &Tools, key: &str, pack_id: &str) -> Value {
    set_phase(tools, key, Phase::Checking);
    let packs = discover_async(tools).await;
    let Some(active) = packs.into_iter().find(|pack| pack.id == pack_id) else {
        fail(
            tools,
            key,
            "check",
            Some(format!("Built-in skill pack '{pack_id}' is not available")),
        );
        return plan::empty();
    };

    let mirror = tools.opts.mirror.clone();
    let proxy = if mirror.is_some() {
        None
    } else {
        tools.proxy().await.url
    };
    let fetcher = Rc::clone(&tools.ext.borrow().deps.fetch_builtin);

    let manifest_file = format!("{}-manifest.json", active.id);
    let manifest_url = builtin_packs::raw_url(&active.source, &active.id, &manifest_file);
    let manifest_bytes = match fetcher(manifest_url, mirror.clone(), proxy.clone()).await {
        Ok(bytes) => bytes,
        Err(detail) => {
            fail(tools, key, "check", Some(detail));
            return plan::empty();
        }
    };
    let remote: PackManifest = match serde_json::from_slice(&manifest_bytes) {
        Ok(manifest) => manifest,
        Err(error) => {
            fail(
                tools,
                key,
                "check",
                Some(format!("Invalid remote pack manifest: {error}")),
            );
            return plan::empty();
        }
    };
    if let Err(detail) = remote.validate() {
        fail(tools, key, "check", Some(detail));
        return plan::empty();
    }

    let now = tools.clock.now_ms();
    set(tools, key, |record| {
        record.row.latest = Some(remote.version.clone());
        record.row.checked_at = Some(now);
    });

    if !builtin_packs::needs_update(&active, &remote) {
        finish(tools, key, Last::Current);
        return plan::empty();
    }

    set_phase(tools, key, Phase::Updating);
    let active_dir = PathBuf::from(&active.active_dir);
    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for (rel, expected_sha) in &remote.files {
        let reused = {
            let active_dir = active_dir.clone();
            let rel = rel.clone();
            let expected_sha = expected_sha.clone();
            off_hub(move || builtin_packs::reuse_verified_file(&active_dir, &rel, &expected_sha))
                .await
        };
        let bytes = match reused {
            Some(bytes) => bytes,
            None => {
                let file_url = builtin_packs::raw_url(&active.source, &active.id, rel);
                match fetcher(file_url, mirror.clone(), proxy.clone()).await {
                    Ok(bytes) => bytes,
                    Err(detail) => {
                        fail(tools, key, "install", Some(detail));
                        return plan::empty();
                    }
                }
            }
        };
        files.insert(rel.clone(), bytes);
    }

    let user_data = PathBuf::from(&tools.opts.user_data);
    let id_owned = active.id.clone();
    let bundled_commit = active.bundled_commit.clone();
    let remote_for_stage = remote.clone();
    let nonce = STAGE_NONCE.fetch_add(1, Ordering::Relaxed);
    let installed = off_hub(move || {
        builtin_packs::stage_and_install(
            &user_data,
            &id_owned,
            &bundled_commit,
            &remote_for_stage,
            &files,
            nonce,
        )
    })
    .await;
    if let Err(detail) = installed {
        fail(tools, key, "install", Some(detail));
        return plan::empty();
    }

    let count = remote.skill_count();
    let to = remote.version.clone();
    set(tools, key, |record| {
        record.row.installed = Some(to.clone());
        record.row.count = (count > 0).then(|| json!(count));
    });
    finish(
        tools,
        key,
        Last::Updated {
            from: active.installed,
            to,
        },
    );
    reload()
}
