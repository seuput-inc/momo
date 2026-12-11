//! `profiles:command` (H(c), routed `tauri-shell -> momo-core`): the page's profile management and project transfer,
//! served here from the profile files (`mod.rs`). Main hears of each change through `profiles.ipcPort`
//! (`profilesChanged`: it re-reads the sidebar's view and tells its paired devices), then the core tells every desktop
//! window (`profiles:changed`, `pages::broadcast`), so none acts on a list it read before. Main is asked before a
//! transfer for the sidebar’s project sessions and worktrees. The caller checks those sessions on the live pool.
//!
//! Only this computer's own windows may call it: a paired page or device is refused here as well as by its policy
//! (`mode: "boundary"` in `ipc-policy.ts`), so no remote client changes this computer's profiles or moves its projects.
//!
//! Hub method `profiles.view {userData, paths, worktrees}` → `{active, foreign}`: main's sidebar list seen from the
//! active profile. Hub method `profiles.release {userData, paths, scope}` → `{state, released}`: main's list dropped
//! those projects (`scope: "active"`, the person removed one; `"ended"`, it left by itself), so their owner lets go.
//! Both are main's own steps on the hub: no page request reaches them (`Request` has no such action).

use crate::handle;
use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::Deserialize;
use serde_json::{Value, json};

use super::{Profiles, Release, refusal};
use crate::ipc::port::IpcPort;
use crate::ipc::{Handled, IpcContext};
use crate::server::{Fault, Registry, Reply};

static PORT: IpcPort = IpcPort::new("profiles_unavailable", "Profiles service is not connected");
/// Every desktop window's push after a profile change (`IPC_EVENTS.PROFILES_CHANGED`).
const PROFILES_CHANGED: &str = "profiles:changed";

pub fn register(registry: &mut Registry) {
    registry.add("profiles.ipcPort", |call| PORT.open_call(call));
    handle!(registry, "profiles.view", |call| async move {
        let params: ViewParams = call.params()?;
        blocking(move || {
            Reply::json(&Profiles::new(&params.user_data).view(&params.paths, &params.worktrees)?)
        })
        .await
    });
    handle!(registry, "profiles.release", |call| async move {
        let params: ReleaseParams = call.params()?;
        blocking(move || {
            Reply::json(&Profiles::new(&params.user_data).release(&params.paths, params.scope)?)
        })
        .await
    });
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReleaseParams {
    user_data: PathBuf,
    #[serde(default)]
    paths: Vec<String>,
    scope: Release,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ViewParams {
    user_data: PathBuf,
    #[serde(default)]
    paths: Vec<String>,
    #[serde(default)]
    worktrees: BTreeMap<String, String>,
}

/// One request of the page (`ProfilesRequest`, `src/shared/profiles.ts`).
#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(tag = "action", rename_all = "camelCase")]
pub enum Request {
    List,
    Create {
        name: String,
    },
    Rename {
        id: String,
        name: String,
    },
    Switch {
        id: String,
    },
    Delete {
        id: String,
        #[serde(default)]
        confirm: Option<String>,
    },
    Transfer {
        path: String,
        from: String,
        to: String,
    },
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, Fault> + Send + 'static,
) -> Result<T, Fault> {
    crate::server::on_pool(work, "The profile call panicked").await?
}

/// A paired page's connection or a paired device never manages this computer's profiles.
pub fn refuse_remote(ctx: &IpcContext) -> Result<(), Fault> {
    if ctx.caller.conn_id.is_some() || ctx.caller.device_id.is_some() {
        return Err(refusal(
            "profile_remote_refused",
            "Profiles can only be changed on this computer",
        ));
    }
    Ok(())
}

/// Project membership from the live sidebar and session index.
#[derive(Debug, Deserialize)]
struct ProjectSessions {
    sessions: Vec<String>,
    worktrees: Vec<String>,
}

pub fn ipc_profiles_command<F>(
    ctx: IpcContext,
    args: Vec<Value>,
    busy: fn(Vec<String>) -> F,
) -> Handled
where
    F: Future<Output = Result<bool, Fault>> + Send + 'static,
{
    Box::pin(async move {
        refuse_remote(&ctx)?;
        let user_data = ctx
            .user_data
            .clone()
            .ok_or_else(|| Fault::new("profiles_unavailable", "No userData for profiles"))?;
        let request: Request =
            serde_json::from_value(args.into_iter().next().unwrap_or(Value::Null))
                .map_err(Fault::invalid_params)?;
        let answer = match request {
            Request::List => {
                return Ok(Some(json!(
                    blocking(move || Profiles::new(&user_data).state()).await?
                )));
            }
            Request::Transfer { path, from, to } => {
                let project: ProjectSessions = serde_json::from_value(
                    PORT.ask(
                        "projectSessions",
                        ctx.clone(),
                        vec![json!({ "path": path })],
                    )
                    .await?,
                )
                .map_err(Fault::internal)?;
                if busy(project.sessions).await? {
                    return Err(refusal(
                        "profile_project_busy",
                        "A session in this project is working: wait for it or stop it first",
                    ));
                }
                json!(
                    blocking(move || Profiles::new(&user_data).transfer(
                        &path,
                        &from,
                        &to,
                        &project.worktrees
                    ))
                    .await?
                )
            }
            other => {
                json!(blocking(move || run(&Profiles::new(&user_data), other)).await?)
            }
        };
        // The sidebar list reads again, then every window hears the change; a page left on an older list is refused by
        // the checks above.
        let state = answer.get("state").cloned().unwrap_or(Value::Null);
        if let Err(fault) = PORT.ask_void("profilesChanged", ctx, vec![]).await {
            eprintln!(
                "momo-core: profiles changed, main not told: {}",
                fault.message
            );
        }
        crate::ipc::pages::broadcast(PROFILES_CHANGED, state);
        Ok(Some(answer))
    })
}

fn run(profiles: &Profiles<'_>, request: Request) -> Result<Value, Fault> {
    Ok(match request {
        Request::List => json!(profiles.state()?),
        Request::Create { name } => {
            let (state, id) = profiles.create(&name)?;
            json!({ "state": state, "id": id })
        }
        Request::Rename { id, name } => json!({ "state": profiles.rename(&id, &name)? }),
        Request::Switch { id } => json!({ "state": profiles.switch(&id)? }),
        Request::Delete { id, confirm } => {
            json!({ "state": profiles.delete(&id, confirm.as_deref())? })
        }
        Request::Transfer { path, from, to } => json!(profiles.transfer(&path, &from, &to, &[])?),
    })
}
