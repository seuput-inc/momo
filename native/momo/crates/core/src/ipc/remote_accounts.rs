//! A paired page can choose models on a second computer. Keep the desktop's
//! account administration path separate and never pass an untyped peer reply
//! (including fields a newer peer might add) through to the page.
use super::{Handled, IpcContext, local_read_window};
use crate::accounts::{
    AccountStatus, AccountsListResponse, OrchestrationGetResponse, OrchestrationUpdateResponse,
};
use crate::remote::devices::host_call;
use crate::server::Fault;
use crate::usage::{UsageHistory, UsageOverview, UsageState};
use serde_json::Value;

pub(super) fn invoke(ctx: IpcContext, args: Vec<Value>) -> Handled {
    if ctx.caller.is_desktop_origin() {
        return crate::remote::ipc_accounts(ctx, args);
    }
    Box::pin(async move {
        // The router checked both the outer workspace grant and the inner
        // operation's grant. Delegated calls and other peers have no page.
        local_read_window(&ctx).ok_or_else(|| Fault::new("forbidden", "Paired page required"))?;
        let channel = host_call::web_account_channel(&args)
            .ok_or_else(|| Fault::new("web_forbidden", "Invalid paired account operation"))?;
        let mut request = args[0].clone();
        if channel == "accounts:list" {
            // As in ipc_accounts_list, a web read cannot start host CLI probes.
            request["args"] = Value::Array(Vec::new());
        }
        let reply = host_call::accounts(&request).await.map_err(|mut fault| {
            fault.message = crate::agent::redact_secrets(&fault.message);
            fault
        })?;
        page_reply(channel, reply)
            .map(Some)
            .map_err(|_| Fault::new("remote_protocol", "Invalid paired account response"))
    })
}

fn page_reply(channel: &str, reply: Value) -> serde_json::Result<Value> {
    use serde_json::{from_value, to_value};
    match channel {
        "accounts:list" => {
            let mut list: AccountsListResponse = from_value(reply)?;
            for account in &mut list.accounts {
                account.custom_base_url = None;
                account.identity = Default::default();
                if let AccountStatus::Error { message } = &mut account.status {
                    message.clear();
                }
            }
            to_value(list)
        }
        "orchestration:get" => to_value(from_value::<OrchestrationGetResponse>(reply)?),
        "orchestration:update" => {
            let mut saved: OrchestrationUpdateResponse = from_value(reply)?;
            saved.error = saved.error.as_deref().map(crate::agent::redact_secrets);
            to_value(saved)
        }
        "usage:history" => to_value(from_value::<UsageHistory>(reply)?),
        "usage:overview" | "usage:refresh" => {
            let mut overview: UsageOverview = from_value(reply)?;
            for entry in &mut overview.entries {
                // Stock's credits payload is arbitrary JSON. Keep only usage
                // figures and omit raw provider errors.
                entry.credits = None;
                entry.credential = None;
                if let UsageState::RefreshFailed { message } = &mut entry.state {
                    message.clear();
                }
            }
            to_value(overview)
        }
        _ => Err(serde::de::Error::custom("Invalid paired account operation")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accounts::{AddApiRequest, ipc, registry_for_dir};
    use crate::agent::types::{BackendId, DirectApiProvider};
    use serde_json::json;

    #[test]
    fn usage_for_the_picker_keeps_quota_but_drops_raw_provider_data() {
        let overview = json!({
            "accountCount":1,"generatedAtMs":10,"sort":{},
            "entries":[{
                "key":"a","accountId":"a","accountLabel":"Team","backend":{"kind":"omp"},
                "provider":"google","windows":[{"id":"day","kind":"daily","used":0.5}],
                "state":{"state":"refresh_failed","message":"Bearer private-canary"},
                "credits":{"accessToken":"private-canary"},"credential":"private-canary"
            }]
        });
        for channel in ["usage:overview", "usage:refresh"] {
            let result = page_reply(channel, overview.clone()).unwrap();
            assert_eq!(result["entries"][0]["windows"][0]["used"], 0.5);
            assert!(!result.to_string().contains("private-canary"));
        }
    }

    #[tokio::test]
    async fn phone_reads_the_paired_catalog_and_saves_fast_roles_without_vault_data() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = IpcContext {
            caller: serde_json::from_value(json!({
                "key":"paired-account:studio","deviceId":"studio","nativeWindow":false
            }))
            .unwrap(),
            user_data: Some(dir.path().to_owned()),
        };
        let reg = registry_for_dir(dir.path());
        let account = reg
            .add_api(AddApiRequest {
                backend: BackendId::DirectApi(DirectApiProvider::Anthropic),
                label: "Team".into(),
                api_key: "sk-ant-private-canary".into(),
                custom_base_url: None,
            })
            .account
            .unwrap();
        // A peer invoking this channel directly cannot relay a second time.
        assert!(
            invoke(
                ctx.clone(),
                vec![json!({"device":"other","channel":"accounts:list","args":[]})]
            )
            .await
            .is_err()
        );

        let mut list = ipc::ipc_accounts_list(ctx.clone(), vec![])
            .await
            .unwrap()
            .unwrap();
        list["accounts"][0]["oauthToken"] = json!("private-canary");
        list["accounts"][0]["storage"]["secretRef"] = json!("private-canary");
        list["accounts"][0]["cachedModels"][0]["apiKey"] = json!("private-canary");
        list["accounts"][0]["customBaseUrl"] = json!("https://example.invalid/private-canary");
        let catalog = page_reply("accounts:list", list).unwrap();
        let row = &catalog["accounts"][0];
        assert_eq!(row["id"], account.id);
        assert_eq!(row["label"], "Team");
        assert_eq!(row["backend"]["provider"], "anthropic");
        assert_eq!(row["status"]["state"], "ready");
        assert!(!catalog.to_string().contains("private-canary"));

        let read = async || {
            let reply = ipc::ipc_orchestration_get(ctx.clone(), vec![])
                .await
                .unwrap()
                .unwrap();
            page_reply("orchestration:get", reply).unwrap()
        };
        let before = read().await;
        let worker = json!({"accountId":account.id,"modelId":"claude-opus-5","speed":"fast"});
        let change = json!({"config":{"worker":worker},"expectedRevision":before["revision"]});
        let reply = ipc::ipc_orchestration_update(ctx.clone(), vec![change.clone()])
            .await
            .unwrap()
            .unwrap();
        let saved = page_reply("orchestration:update", reply).unwrap();
        assert_eq!(saved["ok"], true);
        assert_eq!(saved["config"]["worker"], worker);
        assert_eq!(read().await["config"], saved["config"]);
        assert!(!saved.to_string().contains("private-canary"));
        let stale = ipc::ipc_orchestration_update(ctx.clone(), vec![change])
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            page_reply("orchestration:update", stale).unwrap()["error"],
            "revision_conflict"
        );
    }
}
