//! Machine settings on an authenticated host link. The core installs the local page handlers.
//! Only the arguments below can cross the link. In particular, never pass through a caller,
//! another target device, a preference key or an IPC channel supplied by a peer.

use std::sync::OnceLock;

use momo_base::relock::Relock;
use serde_json::{Value, json};

use super::Devices;
use super::shape::{ANY, STRING, Shape, object};
use crate::ipc::{Caller, Handled, IpcContext};
use crate::server::Fault;
use Shape::{Array, Bool, Choice, Dictionary, Number, Optional, Text};

type Handler = fn(IpcContext, Vec<Value>) -> Handled;
pub(super) type Binding = (&'static str, Input, Handler);
static SERVICES: OnceLock<&'static [Binding]> = OnceLock::new();

/// Each method has exactly one projection and one local handler (omp/ipc.rs).
pub fn install(services: &'static [Binding]) {
    let _ = SERVICES.set(services);
}

pub(super) fn lookup(name: &str) -> Option<&'static Binding> {
    SERVICES.get()?.iter().find(|(method, ..)| *method == name)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Input {
    Read,
    Field(&'static str),
    ToolsAutoUpdate,
    Launch,
    LaunchUpdate,
    Permission,
    Resources,
    /// What a resources row does (`resources:act`), the confirmed kinds only.
    ResourcesAct,
    GiveBack,
    Cli,
    Stats,
    /// Profile-scoped model requests. Omit the device argument on this host.
    Account(&'static Input),
    Provider,
    Delete,
    Override,
}

// CustomProviderInputSchema in remote/app-protocol.ts. Stock still checks option values.
const STRINGS: Shape = Dictionary(&STRING);
const NUM: Shape = Optional(&Number);
const MODEL: Shape = object! {
    id: Text(1, ANY), name: Optional(&STRING), api: Optional(&STRING), baseUrl: Optional(&STRING),
    reasoning: Optional(&Bool), thinking: Optional(&object! {
        mode: STRING, efforts: Array(&STRING, ANY), defaultLevel: Optional(&STRING), supportsDisplay: Optional(&Bool)
    }),
    input: Optional(&Array(&Choice(&["text", "image"]), ANY)), supportsTools: Optional(&Bool),
    cost: Optional(&object! { input: NUM, output: NUM, cacheRead: NUM, cacheWrite: NUM }),
    premiumMultiplier: NUM, contextWindow: NUM, maxTokens: NUM, omitMaxOutputTokens: Optional(&Bool),
    headers: Optional(&STRINGS)
};
const PROVIDER: Shape = object! {
    id: Text(1, 200), onlyIfAbsent: Optional(&Shape::True), api: STRING, baseUrl: STRING,
    apiKey: Optional(&STRING), clearApiKey: Optional(&Bool), auth: Optional(&STRING), authHeader: Optional(&Bool),
    headers: Optional(&STRINGS), discovery: Optional(&object! {type: STRING, timeoutMs: NUM}),
    disableStrictTools: Optional(&Bool), transport: Optional(&Choice(&["pi-native"])),
    extraBody: Optional(&Dictionary(&Shape::Json)), models: Array(&MODEL, ANY)
};

// `ResourcesAction` a paired device may ask for. Removing worktrees has its own checks (`host.git.retire`), and what
// this computer cleans up by itself is set on this computer.
const RESOURCES_ACTION: Shape = Shape::Tagged(
    "kind",
    &[
        ("sleep", object! {path: Text(1, ANY)}),
        (
            "endSession",
            object! {tag: Text(1, 200), picked: Bool, ompPid: Optional(&Number)},
        ),
        (
            "closePty",
            object! {id: Text(1, 200), incarnation: Text(1, 200)},
        ),
        ("endAll", object! {}),
    ],
);

impl Input {
    fn args(self, params: &Value) -> Option<Vec<Value>> {
        Some(match self {
            Self::Read => vec![],
            // The local handler validates the update action, rotation mode, switch or model selector.
            // A missing pick must not turn into a request to clear the stored selection.
            Self::Field(key) => vec![params.get(key)?.clone()],
            Self::ToolsAutoUpdate => {
                vec![json!({"key":"toolsAutoUpdate","value":params["enabled"].as_bool()?})]
            }
            Self::Launch | Self::LaunchUpdate => {
                let cwd = params["cwd"]
                    .as_str()
                    .filter(|cwd| crate::control::js::is_absolute(cwd))?;
                let mut payload = json!({"cwd":cwd});
                if self == Self::LaunchUpdate {
                    payload["patch"] = Dictionary(&Shape::Json).read(&params["patch"])?;
                }
                vec![payload]
            }
            Self::Permission => {
                // The local permissions entry point owns the list of known permissions.
                vec![object! {permission: STRING, paneOnly: Optional(&Bool)}.read(params)?]
            }
            Self::Resources => {
                let view = object! {detail: Optional(&Bool)}.read(params)?;
                vec![json!({"machine":true,"detail":view["detail"] == true})]
            }
            Self::ResourcesAct => vec![RESOURCES_ACTION.read(&params["action"])?],
            Self::GiveBack => vec![Text(1, 200).read(&params["tabId"])?],
            Self::Cli => {
                let action = params["action"].as_str()?;
                let mut args = vec![json!(action)];
                if let Some(cli) = params.get("cli") {
                    args.push(json!(cli.as_str()?));
                } else if action != "check" {
                    return None;
                }
                args
            }
            Self::Stats => {
                vec![object! { path: Text(1,512), params: Optional(&STRINGS) }.read(params)?]
            }
            Self::Account(operation) => {
                let mut args = operation.args(params)?;
                args.push(Value::Null);
                args.push(Text(1, 128).read(&params["accountId"])?);
                args
            }
            Self::Provider => vec![PROVIDER.read(&params["input"])?],
            Self::Delete => vec![Text(1, ANY).read(&params["id"])?],
            Self::Override => vec![
                Text(1, 200).read(&params["provider"])?,
                Text(1, 400).read(&params["modelId"])?,
                super::machine::model_override(params.get("override")?)?,
            ],
        })
    }
}

pub(super) fn authorized_peer(devices: &Devices, link: u64) -> Result<String, Fault> {
    let refused = || Fault::new("remote_blocked", "This device may not use this computer");
    let device = {
        let inner = devices.inner();
        if inner.disposed || !inner.host_enabled || !inner.host.running {
            return Err(refused());
        }
        inner.host.peer(link).ok_or_else(refused)?
    };
    if devices.peers.relock().get(&device).is_none() {
        return Err(refused());
    }
    Ok(device)
}

pub(super) async fn serve(
    devices: &Devices,
    link: u64,
    &(method, input, handle): &Binding,
    params: &Value,
) -> Result<Value, Fault> {
    let device = authorized_peer(devices, link)?;
    let ctx = IpcContext {
        user_data: Some(devices.user_data.clone()),
        caller: Caller {
            key: format!("paired-machine:{device}"),
            window: None,
            conn_id: None,
            device_id: Some(device),
            schedule_reservation_id: None,
            native_window: Some(false),
        },
    };
    let invalid = || Fault::new("remote_error", format!("Invalid {method} parameters"));
    let args = input.args(params).ok_or_else(invalid)?;
    match handle(ctx, args).await {
        Ok(value) => Ok(value.unwrap_or(Value::Null)),
        Err(fault)
            if matches!(input, Input::Field(_) | Input::Cli)
                && matches!(
                    fault.code.as_ref(),
                    "invalid_preference_key" | "invalid_params"
                ) =>
        {
            Err(invalid())
        }
        Err(fault) => Err(fault),
    }
}

#[cfg(test)]
mod tests {
    use super::Input::*;
    use super::*;

    #[test]
    fn a_device_cannot_choose_another_host_a_caller_or_a_preference() {
        let parameters = json!({
            "device":"outside", "caller":{"key":"other"}, "key":"secret",
            "enabled":false, "action":"check", "cli":"codex", "path":"/report",
            "params":{"period":"day"}
        });
        assert_eq!(Read.args(&parameters), Some(vec![]));
        assert_eq!(
            Cli.args(&parameters),
            Some(vec![json!("check"), json!("codex")])
        );
        assert_eq!(
            ToolsAutoUpdate.args(&parameters),
            Some(vec![json!({"key":"toolsAutoUpdate","value":false})])
        );
        assert_eq!(
            Stats.args(&parameters),
            Some(vec![json!({"path":"/report","params":{"period":"day"}})])
        );
        assert_eq!(Field("pick").args(&parameters), None);
        assert_eq!(
            Field("pick").args(&json!({"pick":null})),
            Some(vec![Value::Null])
        );
        assert_eq!(
            Cli.args(&json!({"action":"check"})),
            Some(vec![json!("check")])
        );
        for (input, bad) in [
            (Cli, json!({"action":"update"})),
            (Cli, json!({"action":"check","cli":null})),
            (ToolsAutoUpdate, json!({"enabled":1})),
            (Stats, json!({"path":"x".repeat(513)})),
            (Stats, json!({"path":"/report","params":{"days":7}})),
            (Delete, json!({"id":""})),
        ] {
            assert_eq!(input.args(&bad), None);
        }
    }

    #[test]
    fn permissions_launch_profiles_and_resources_only_take_their_own_arguments() {
        let params = json!({
            "device":"outside", "caller":"w2", "cwd":"/workspace", "patch":{"noRules":true},
            "permission":"microphone","paneOnly":true,"cleanup":true,"detail":true
        });
        assert_eq!(
            Launch.args(&params),
            Some(vec![json!({"cwd":"/workspace"})])
        );
        assert_eq!(
            LaunchUpdate.args(&params),
            Some(vec![json!({"cwd":"/workspace","patch":{"noRules":true}})])
        );
        assert_eq!(
            Permission.args(&params),
            Some(vec![json!({"permission":"microphone","paneOnly":true})])
        );
        assert_eq!(
            Resources.args(&params),
            Some(vec![json!({"machine":true,"detail":true})])
        );
        assert_eq!(
            Resources.args(&json!({})),
            Some(vec![json!({"machine":true,"detail":false})])
        );
        let sleep = json!({"kind":"sleep","path":"/workspace"});
        assert_eq!(
            ResourcesAct
                .args(&json!({"action":{"kind":"sleep","path":"/workspace","device":"outside"}})),
            Some(vec![sleep])
        );
        assert_eq!(
            ResourcesAct.args(&json!({"action":{"kind":"endAll"}})),
            Some(vec![json!({"kind":"endAll"})])
        );
        for refused in [
            json!({"kind":"remove","path":"/workspace"}),
            json!({"kind":"cleanupRunNow"}),
            json!({"kind":"dismiss","path":"/workspace","dismissed":true}),
            json!({"kind":"endSession","tag":"t"}),
            json!(null),
        ] {
            assert_eq!(ResourcesAct.args(&json!({"action":refused})), None);
        }
        assert_eq!(
            GiveBack.args(&json!({"tabId":"t1","device":"outside"})),
            Some(vec![json!("t1")])
        );
        assert_eq!(GiveBack.args(&json!({"tabId":""})), None);
        assert_eq!(Launch.args(&json!({"cwd":"relative"})), None);
        assert_eq!(
            LaunchUpdate.args(&json!({"cwd":"/workspace","patch":[]})),
            None
        );
        assert_eq!(
            Permission.args(&json!({"permission":"screen","paneOnly":"true"})),
            None
        );
        assert_eq!(Resources.args(&json!({"detail":null})), None);
    }

    #[test]
    fn account_models_require_an_id_and_never_forward_a_device_or_directory() {
        let input = json!({"id":"p","api":"api","baseUrl":"","models":[]});
        let mut params = json!({
            "device":"other","dir":"/outside","accountId":"acc_test",
            "input":input,"id":"p","provider":"p","modelId":"m","override":null
        });
        for (operation, mut expected) in [
            (Account(&Read), vec![]),
            (Account(&Provider), vec![input]),
            (Account(&Delete), vec![json!("p")]),
            (
                Account(&Override),
                vec![json!("p"), json!("m"), Value::Null],
            ),
        ] {
            expected.extend([Value::Null, json!("acc_test")]);
            assert_eq!(operation.args(&params), Some(expected));
            assert_eq!(operation.args(&json!({})), None);
        }
        for invalid in [Value::Null, json!(""), json!(42), json!("x".repeat(129))] {
            params["accountId"] = invalid;
            assert!(Account(&Provider).args(&params).is_none());
        }
    }

    #[test]
    fn projects_provider_models_and_checks_overrides_before_the_stock_writer() {
        let model = json!({"id":"m","cost":{"input":1.25},"input":["text","image"]});
        let provider = json!({"id":"p","api":"api","baseUrl":"","onlyIfAbsent":true,
            "extraBody":{"flags":[false,{"mode":3}]},"models":[model]});
        let mut wire = json!({"input":provider});
        wire["input"]["extra"] = json!("ignore");
        wire["input"]["models"][0]["cost"]["extra"] = json!(7);
        assert_eq!(Provider.args(&wire), Some(vec![provider]));
        wire["input"]["models"][0]["input"] = json!(["unknown"]);
        assert_eq!(Provider.args(&wire), None);
        let mut target = json!({"provider":"p","modelId":"m","override":null});
        assert_eq!(
            Override.args(&target),
            Some(vec![json!("p"), json!("m"), Value::Null])
        );
        target["override"] = json!({"thinking":{"mode":"on","efforts":[]}});
        assert_eq!(Override.args(&target), None);
        target["override"]["thinking"]["efforts"] = json!(["high"]);
        assert!(Override.args(&target).is_some());
        target["modelId"] = json!("x".repeat(401));
        assert_eq!(Override.args(&target), None);
    }
}
