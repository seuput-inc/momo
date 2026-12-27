//! Account actions on the same state the device login updates. Command output and
//! errors come from the existing gh/git operations in the parent module.
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::service::Service;
use super::{Check, Filled, Runs, Tools, check, fill_identity, logout, natives, star, switch};
use crate::control::js::string_of_value;
use crate::server::{Fault, Scope};

impl Runs {
    /// These faults can also be pushed as page state, outside the gh wire reply.
    pub(super) fn scrub(&self, mut fault: Fault) -> Fault {
        fault.message = self.gh.scrub(self.git.scrub(fault.message));
        fault
    }

    pub(super) async fn checked(&self) -> Result<Check, Fault> {
        check(self.tool(&self.gh).as_ref(), self.tool(&self.git).as_ref())
            .await
            .map_err(|e| self.scrub(e))
    }

    pub(super) async fn filled(&self) -> Result<Filled, Fault> {
        fill_identity(self.tool(&self.gh).as_ref(), self.tool(&self.git).as_ref())
            .await
            .map_err(|e| self.scrub(e))
    }

    pub(super) async fn sign_out(&self, login: Option<&str>) -> Result<(), Fault> {
        logout(&self.gh()?, login).await.map_err(|e| self.scrub(e))
    }

    pub(super) async fn switch_to(&self, login: &str) -> Result<(), Fault> {
        switch(&self.gh()?, login).await.map_err(|e| self.scrub(e))
    }

    pub(super) async fn repository_star(&self, repo: &str, set: bool) -> Result<bool, Fault> {
        star(&self.gh()?, repo, set)
            .await
            .map_err(|e| self.scrub(e))
    }
}

impl Service {
    async fn runs(&self, git: bool) -> Result<Runs, Fault> {
        let tools = if let Some(port) = &self.port {
            port.ask("tools", &json!({ "git": git })).await?
        } else {
            let git = async { if git { natives::find_git().await } else { None } };
            let (gh, git) = tokio::join!(natives::find_gh(), git);
            Tools {
                gh: gh.map(natives::runner),
                git: git.map(natives::runner),
                cwd: natives::home(),
            }
        };
        Ok(Runs::new(tools, Scope::detached()).await)
    }

    pub(super) async fn refresh(&self, force: bool) {
        // A forced check queues behind its predecessor. A reader that joined an
        // existing check shares even a failure, while a later reader may retry.
        let mut checked_at = if force {
            self.check.lock().await
        } else if let Ok(guard) = self.check.try_lock() {
            guard
        } else {
            drop(self.check.lock().await);
            return;
        };
        if !force && checked_at.is_some_and(|at| at.elapsed() < Duration::from_secs(10)) {
            return;
        }
        self.patch(json!({ "checking": true }));
        match async { self.runs(true).await?.checked().await }.await {
            Ok(check) => {
                *checked_at = Some(Instant::now());
                self.change(|state| {
                    state["status"] = json!(check.status);
                    state["identity"] = json!(check.identity);
                    state["checking"] = false.into();
                    if state["error"]["action"] == "check" {
                        state["error"] = Value::Null;
                    }
                });
                if self.port.is_none() && check.status.authenticated {
                    natives::authenticated();
                }
            }
            Err(fault) => self.patch(json!({
                "checking": false, "error": { "action": "check", "message": fault.message }
            })),
        }
    }

    async fn act(&self, action: &str, work: impl Future<Output = Result<(), Fault>>) {
        self.patch(json!({ "busy": action, "error": null }));
        match work.await {
            Ok(()) => self.patch(json!({ "busy": null })),
            Err(fault) => self.patch(json!({
                "busy": null, "error": { "action": action, "message": fault.message }
            })),
        }
    }

    pub(super) async fn fill_identity(&self) {
        // A manual click can arrive as soon as login succeeds, while the automatic
        // fill still holds git's config lock. Both callers share the completed state.
        let Ok(_writer) = self.identity.try_lock() else {
            drop(self.identity.lock().await);
            return;
        };
        self.act("identity", async {
            self.patch(json!(self.runs(true).await?.filled().await?));
            Ok(())
        })
        .await;
    }

    async fn account_changed(&self) {
        // A newer login may already be running while gh was switching or signing out.
        self.clear_finished_flow();
        self.refresh(true).await;
    }

    pub(super) async fn logout(&self) {
        self.cancel();
        self.act("logout", async {
            let runs = self.runs(false).await?;
            runs.sign_out(self.state()["status"]["login"].as_str())
                .await?;
            self.account_changed().await;
            Ok(())
        })
        .await;
    }

    pub(super) async fn switch_account(&self, login: Option<&Value>) {
        self.act("switch", async {
            let account = login.and_then(Value::as_str).filter(|name| {
                self.state()["status"]["otherAccounts"]
                    .as_array()
                    .is_some_and(|others| others.iter().any(|other| other == name))
            });
            let Some(account) = account else {
                let label = login.map_or_else(|| "undefined".to_owned(), string_of_value);
                return Err(Fault::new(
                    "unknown_account",
                    format!("Not a signed-in GitHub account: {label}"),
                ));
            };
            self.cancel();
            self.runs(false).await?.switch_to(account).await?;
            self.account_changed().await;
            Ok(())
        })
        .await;
    }

    pub(super) async fn product_star(&self, set: bool, repo: &str) -> Result<Value, Fault> {
        let runs = self.runs(false).await?;
        if runs.tool(&runs.gh).is_none() {
            return Ok(json!({ "starred": null, "error": "gh_missing" }));
        }
        if self.state()["status"]["authenticated"] != true {
            self.refresh(false).await;
            if self.state()["status"]["authenticated"] != true {
                return Ok(json!({ "starred": null, "error": "not_signed_in" }));
            }
        }
        Ok(match runs.repository_star(repo, set).await {
            Ok(starred) => json!({ "starred": starred, "error": null }),
            Err(fault) => json!({ "starred": null, "error": "failed", "message": fault.message }),
        })
    }
}
