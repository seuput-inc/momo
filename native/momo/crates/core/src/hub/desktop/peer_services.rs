//! Operations on this host. The authenticated device supplies no caller, Git
//! runner, profile path or reservation key.
use super::*;
use crate::remote::{
    self,
    devices::routes::WireRequest,
    quota::{self, Which},
};

impl Services {
    pub(super) async fn paired_run(
        &self,
        method: &str,
        peer: String,
        params: Value,
        wire: WireRequest,
    ) -> R<Value> {
        let caller = format!("peer:{peer}");
        let (rpc, args, weight) = match method {
            "host.modelSetup.status" => {
                return self
                    .call("stats.modelSetupStatus", json!({"caller":caller}))
                    .await;
            }
            "host.modelSetup.abort" => {
                return self
                    .call("stats.abortModelSetup", json!({"caller":caller}))
                    .await;
            }
            "host.bench.abort" => {
                return self
                    .call("stats.abortBenchmark", json!({"caller":caller}))
                    .await;
            }
            "host.modelSetup.run" if params["request"].is_object() => (
                "stats.runModelSetup",
                json!({"caller":caller,"request":params["request"]}),
                1,
            ),
            "host.bench.run" => {
                let weight = crate::stats::benchmark_weight(&params["options"])?;
                let cwd = if let Some(rtab) = params.get("rtab") {
                    let tab = rtab
                        .as_str()
                        .ok_or_else(|| Fault::invalid_params("Invalid benchmark tab"))?;
                    crate::pool::peer::workspace(peer.clone(), tab.to_owned(), wire.link).await?
                } else {
                    None
                };
                let cwd = match cwd {
                    Some(dir) => json!(dir),
                    None => {
                        self.call(
                            "fs.defaultWorkspace",
                            json!({"home":momo_base::paths::momo_home(),"create":true}),
                        )
                        .await?
                    }
                };
                (
                    "stats.runBenchmark",
                    json!({"caller":caller,"options":params["options"],"cwd":cwd}),
                    weight,
                )
            }
            _ => return Err(Fault::invalid_params("Invalid paired run")),
        };
        if !remote::has_link(wire.link) {
            return Err(Fault::cancelled());
        }
        let key = format!("run:{}", wire.key);
        bots::reserve_requests(&self.profile, &peer, &key, weight, false)?;
        let mut answer = self.call(rpc, args).await?;
        if answer["notStarted"] == true {
            quota::refund(&self.profile, Which::Peers, &peer, &key)?;
        }
        Ok(answer["value"].take())
    }

    pub(super) async fn artifact(
        &self,
        method: &str,
        peer: &str,
        params: Value,
        link: u64,
    ) -> R<Value> {
        use crate::remotebytes::artifact::{ARTIFACT_CHUNK_BYTES, ARTIFACT_MAX_BYTES};
        let invalid = || Fault::invalid_params("Invalid artifact request");
        let (operation, args) = if method == "host.item.artifact" {
            let offset = params["offset"]
                .as_u64()
                .filter(|n| *n <= ARTIFACT_MAX_BYTES)
                .ok_or_else(invalid)?;
            let length = params["length"]
                .as_u64()
                .filter(|n| (1..=ARTIFACT_CHUNK_BYTES).contains(n))
                .ok_or_else(invalid)?;
            (
                "pairedArtifactExport",
                json!({"peer":peer,"tab":params["itemTab"],"path":params["path"],"offset":offset,"length":length}),
            )
        } else {
            (
                "pairedArtifactRead",
                json!({"device":peer,"id":params["id"]}),
            )
        };
        let live = || {
            remote::has_link(link) && self.links().is_some_and(|l| l.paired_name(peer).is_some())
        };
        let blocked = || Fault::new("remote_blocked", "This connection cannot read artifacts");
        let control = self.control().filter(|_| live()).ok_or_else(blocked)?;
        let answer = self
            .call(
                "agentControl.call",
                json!({"port":control.host.port().id(),"method":operation,"args":args}),
            )
            .await?;
        if !live() {
            return Err(blocked());
        }
        Ok(answer)
    }
}

pub(super) async fn git(method: &str, params: Value, peer: &str, link: u64) -> R<Value> {
    use crate::git::{branches, project::default_git_runner, run::Git};
    let invalid = || Fault::invalid_params("Invalid paired worktree request");
    if method == "host.git.create" {
        let base = params["baseCwd"]
            .as_str()
            .filter(|p| Path::new(p).is_absolute())
            .ok_or_else(invalid)?;
        let name = params["name"]
            .as_str()
            .filter(|n| !n.is_empty())
            .ok_or_else(invalid)?;
        let prefix = params["branchPrefix"].as_str().ok_or_else(invalid)?;
        let reference = &params["baseRef"];
        if !reference.is_null() && !reference.is_string() {
            return Err(invalid());
        }
        // A new task's sheet may take back a work item's branch, or name folders of `.momo/sparse`.
        let branch = &params["branch"];
        if !branch.is_null() && !branch.is_object() {
            return Err(invalid());
        }
        let input = json!({"baseCwd":base,"name":name,"branchPrefix":prefix,"baseRef":reference,
            "branch":branch,"sparse":params["sparse"],"requestId":params["requestId"]});
        return crate::pool::create_for_peer(&input).await;
    }
    let tree: branches::WorktreeRef =
        serde_json::from_value(params["worktree"].clone()).map_err(|_| invalid())?;
    if !Path::new(&tree.path).is_absolute()
        || !Path::new(&tree.base_cwd).is_absolute()
        || !(1..=255).contains(&tree.branch.encode_utf16().count())
        || tree.branch.starts_with('-')
    {
        return Err(invalid());
    }
    match method {
        "host.git.merge" => {
            let label = params["label"].as_str().unwrap_or_default();
            let args = json!({"worktree":tree,"label":label});
            return crate::pool::worker_worktree("mergeBranch", args).await;
        }
        "host.git.retire" | "host.git.discard" => {
            // The caller names the folder, so only one Momo made here goes: its real path is asked, never its name.
            let home = momo_base::paths::momo_home();
            if !crate::git::momo_made_below(&home, Path::new(&tree.path)).await {
                return Err(invalid());
            }
            if method == "host.git.discard" {
                return crate::pool::discard_item_tree(json!(tree)).await;
            }
            if let Some(tab) = params.get("finishedItemTab") {
                // The authenticated owner can release only its exact binding.
                // The host still checks tabs, processes, local items and Git.
                let tab = tab.as_str().ok_or_else(invalid)?;
                let step = json!({"op":"releaseCheckout","tree":tree,"session":params["session"]});
                super::managed::item_receipt(peer, link, tab, step).await?;
            }
            let args =
                json!({"worktree":tree,"session":params["session"],"trigger":"paired-device"});
            return crate::pool::worker_worktree("removeSafeWorktree", args).await;
        }
        _ => {}
    }
    let runner = default_git_runner()
        .await
        .ok_or_else(|| Fault::new("error", "Git is not installed or not on PATH"))?;
    let git = Git::new(runner, Scope::detached());
    match method {
        "host.git.facts" => Ok(json!(branches::facts(&git, &tree).await?)),
        "host.git.evidence" => {
            let length = params["diffChars"]
                .as_u64()
                .filter(|v| *v <= 200_000)
                .ok_or_else(invalid)?;
            Ok(json!(
                branches::evidence(&git, &tree, length as usize).await?
            ))
        }
        "host.git.landing" => Ok(json!(branches::worker_landing(&git, &tree).await?)),
        _ => Err(invalid()),
    }
}

#[cfg(test)]
pub(super) mod tests;
