//! `vms:command` (H(c), routed `tauri-shell -> momo-core`): the Settings page's local VM recipes and the VMs they
//! own, served from the files and the runner in `mod.rs`. Every change is pushed to main through `vms.ipcPort`
//! (`vmsChanged`), which tells every desktop window, so no window acts on a list it read before.
//!
//! Only this computer's own windows may call it: a paired page's connection, a paired device and a caller main acts
//! for (an agent's `momo_app`, `nativeWindow: false`) are refused here as well as by the page policy (`mode:
//! "boundary"` in `ipc-policy.ts`), so nothing but the person at this computer runs a recipe's commands.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

use serde::Deserialize;
use serde_json::{Value, json};

use super::{RecipeInput, Vms, VmsState, refusal};
use crate::ipc::port::IpcPort;
use crate::ipc::{Caller, Handled, IpcContext};
use crate::server::{Fault, Registry};

static PORT: IpcPort = IpcPort::new("vms_unavailable", "The VM service is not connected");

/// One service per `<userData>`: its ledger and its operations in flight.
static SERVICES: LazyLock<Mutex<HashMap<PathBuf, Arc<Vms>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub(crate) fn register(registry: &mut Registry) {
    registry.add("vms.ipcPort", |call| PORT.open_call(call));
}

/// The service of `user_data`, opened (and its ledger reconciled) on first use.
fn service(user_data: &Path) -> Result<Arc<Vms>, Fault> {
    let mut services = SERVICES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(vms) = services.get(user_data) {
        return Ok(Arc::clone(vms));
    }
    let runtime = tokio::runtime::Handle::try_current().ok();
    let vms = Vms::open(
        Vms::dir_of(user_data),
        Box::new(move |state: &VmsState| tell(runtime.as_ref(), state)),
    )?;
    services.insert(user_data.to_owned(), Arc::clone(&vms));
    Ok(vms)
}

/// Tells main, which tells every desktop window; a main not yet connected reads the state when a page asks.
fn tell(runtime: Option<&tokio::runtime::Handle>, state: &VmsState) {
    let Some(runtime) = runtime else { return };
    if !PORT.is_connected() {
        return;
    }
    let state = json!(state);
    runtime.spawn(async move {
        let ctx = IpcContext {
            caller: Caller {
                key: "core".to_owned(),
                window: None,
                conn_id: None,
                device_id: None,
                schedule_reservation_id: None,
                native_window: None,
            },
            user_data: None,
        };
        if let Err(fault) = PORT.ask_value("vmsChanged", ctx, vec![state]).await {
            eprintln!("momo-core: vms changed, main not told: {}", fault.message);
        }
    });
}

/// When the core starts (`ipc.start` names `<userData>`): what a previous run left in flight is resolved now, not at
/// the page's first look.
pub(crate) fn resume_at_start(user_data: &Path) {
    if !Vms::dir_of(user_data).exists() {
        return;
    }
    if let Err(fault) = service(user_data) {
        eprintln!("momo-core: vms: the ledger was not read: {}", fault.message);
    }
}

/// One request of the page (`VmsRequest`, `src/shared/ephemeral-vms.ts`).
#[derive(Debug, Deserialize)]
#[serde(tag = "action", rename_all = "camelCase")]
pub(crate) enum Request {
    List,
    SaveRecipe {
        recipe: RecipeInput,
    },
    ImportRepo {
        project: String,
    },
    Approve {
        id: String,
        fingerprint: String,
    },
    DeleteRecipe {
        id: String,
    },
    Create {
        recipe: String,
    },
    Cancel {
        id: String,
    },
    Stop {
        id: String,
    },
    Resume {
        id: String,
    },
    Refresh {
        id: String,
    },
    Destroy {
        id: String,
        #[serde(default)]
        confirm: Option<String>,
    },
    Dismiss {
        id: String,
    },
}

/// Only the person at this computer: never a paired page or device, never a caller main acts for.
pub(crate) fn refuse_remote(caller: &Caller) -> Result<(), Fault> {
    if caller.conn_id.is_some() || caller.device_id.is_some() || caller.native_window == Some(false)
    {
        return Err(refusal(
            "vm_remote_refused",
            "Local VM recipes run only from this computer's own windows",
        ));
    }
    Ok(())
}

pub(crate) fn ipc_vms_command(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        refuse_remote(&ctx.caller)?;
        let user_data = ctx
            .user_data
            .clone()
            .ok_or_else(|| Fault::new("vms_unavailable", "No userData for VMs"))?;
        let request: Request =
            serde_json::from_value(args.into_iter().next().unwrap_or(Value::Null))
                .map_err(|error| Fault::new("invalid_params", error.to_string()))?;
        let vms = service(&user_data)?;
        tokio::task::spawn_blocking(move || run(&vms, request))
            .await
            .map_err(|_| Fault::new("internal", "The VM call panicked"))?
            .map(Some)
    })
}

pub(crate) fn run(vms: &Arc<Vms>, request: Request) -> Result<Value, Fault> {
    Ok(match request {
        Request::List => json!(vms.state()),
        Request::SaveRecipe { recipe } => {
            let (state, id) = vms.save_recipe(&recipe)?;
            json!({ "state": state, "id": id })
        }
        Request::ImportRepo { project } => {
            let (state, ids) = vms.import_repo(&project)?;
            json!({ "state": state, "ids": ids })
        }
        Request::Approve { id, fingerprint } => json!({ "state": vms.approve(&id, &fingerprint)? }),
        Request::DeleteRecipe { id } => json!({ "state": vms.delete_recipe(&id)? }),
        Request::Create { recipe } => {
            let (state, id) = vms.create(&recipe)?;
            json!({ "state": state, "id": id })
        }
        Request::Cancel { id } => json!({ "state": vms.cancel(&id)? }),
        Request::Stop { id } => json!({ "state": vms.stop(&id)? }),
        Request::Resume { id } => json!({ "state": vms.resume(&id)? }),
        Request::Refresh { id } => json!({ "state": vms.refresh(&id)? }),
        Request::Destroy { id, confirm } => {
            json!({ "state": vms.destroy(&id, confirm.as_deref())? })
        }
        Request::Dismiss { id } => json!({ "state": vms.dismiss(&id)? }),
    })
}
