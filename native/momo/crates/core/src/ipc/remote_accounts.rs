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
use serde_json::{Map, Value, json};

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

/// What a page is told of each account a computer's bots and schedules use, as `shared/bot-connectors.ts`,
/// `mail-accounts.ts` and `trackers.ts` type it.
const SLACK: [&str; 7] = [
    "id",
    "team",
    "teamId",
    "botUserId",
    "socketMode",
    "signingSecret",
    "needsReentry",
];
const MAILBOX: [&str; 9] = [
    "id",
    "label",
    "host",
    "port",
    "username",
    "mailbox",
    "address",
    "hasPassword",
    "needsReentry",
];
const TRACKER: [&str; 7] = [
    "id",
    "provider",
    "label",
    "siteUrl",
    "authType",
    "gateway",
    "needsReconnect",
];

/// The plain fields `keys` name of a peer's `row`. One that is a list or an object is no answer of this kind.
fn told(row: &Value, keys: &[&str]) -> serde_json::Result<Map<String, Value>> {
    let wrong = || serde::de::Error::custom("Invalid paired account row");
    let row = row.as_object().ok_or_else(wrong)?;
    let mut kept = Map::new();
    for key in keys {
        match row.get(*key) {
            Some(Value::Array(_) | Value::Object(_)) => return Err(wrong()),
            // Whether a signing secret is kept, never the secret.
            Some(value) if *key == "signingSecret" && !value.is_boolean() => return Err(wrong()),
            Some(value) => {
                kept.insert((*key).to_owned(), value.clone());
            }
            None => {}
        }
    }
    Ok(kept)
}

fn rows(list: &Value, keys: &[&str]) -> serde_json::Result<Vec<Map<String, Value>>> {
    let list = list
        .as_array()
        .ok_or_else(|| serde::de::Error::custom("Invalid paired account list"))?;
    list.iter().map(|row| told(row, keys)).collect()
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
        "bot-connectors:command" => Ok(json!({
            "slack": rows(&reply["slack"], &SLACK)?,
            "google": rows(&reply["google"], &["id", "email", "needsReentry"])?,
        })),
        "mail-accounts:command" => Ok(json!({"accounts": rows(&reply["accounts"], &MAILBOX)?})),
        "trackers:command" => {
            let mut accounts = rows(&reply["accounts"], &TRACKER)?;
            for (row, from) in accounts
                .iter_mut()
                .zip(reply["accounts"].as_array().into_iter().flatten())
            {
                row.insert(
                    "viewer".into(),
                    told(&from["viewer"], &["id", "name", "email"])?.into(),
                );
            }
            let selected = told(&reply["selected"], &["linear", "jira"])?;
            Ok(json!({"accounts": accounts, "selected": selected}))
        }
        _ => Err(serde::de::Error::custom("Invalid paired account operation")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accounts::{AddApiRequest, ipc, registry_for_dir};
    use crate::agent::types::{BackendId, DirectApiProvider};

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

    /// The accounts a second computer's bots use, as its own core lists them; a newer peer's extra fields stay out.
    #[test]
    fn a_page_reads_which_accounts_a_second_computers_connectors_use() {
        let slack = json!({"id":"slack-1","team":"Acme","teamId":"T1","botUserId":"U1","socketMode":true,
            "signingSecret":false,"needsReentry":false});
        let google = json!({"id":"google-1","email":"me@example.com","needsReentry":false});
        let mailbox = json!({"id":"m1","label":"Work","host":"imap.example.com","port":993,"username":"me",
            "mailbox":"INBOX","address":"","hasPassword":true,"needsReentry":false});
        let tracker = json!({"id":"linear-1","provider":"linear","label":"Acme",
            "viewer":{"id":"u1","name":"Ana"},"siteUrl":"https://linear.app/acme","needsReconnect":false});
        for (channel, answer) in [
            (
                "bot-connectors:command",
                json!({"slack":[slack],"google":[google]}),
            ),
            ("mail-accounts:command", json!({"accounts":[mailbox]})),
            (
                "trackers:command",
                json!({"accounts":[tracker],"selected":{"linear":"linear-1","jira":null}}),
            ),
        ] {
            let request = [json!({"device":"studio","channel":channel,
                "args":[{"action": if channel == "trackers:command" { "state" } else { "list" }}]})];
            assert_eq!(host_call::web_account_channel(&request), Some(channel));
            assert_eq!(page_reply(channel, answer.clone()).unwrap(), answer);
            let mut newer = answer.clone();
            newer["token"] = json!("private-canary");
            for list in ["slack", "google", "accounts"] {
                if let Some(row) = newer.get_mut(list).and_then(|rows| rows.get_mut(0)) {
                    row["refreshToken"] = json!("private-canary");
                }
            }
            assert_eq!(page_reply(channel, newer).unwrap(), answer);
            assert!(page_reply(channel, json!({"error":"no"})).is_err());
        }
        let mut told = slack;
        told["signingSecret"] = json!("private-canary");
        let answer = json!({"slack":[told],"google":[]});
        assert!(page_reply("bot-connectors:command", answer).is_err());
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
