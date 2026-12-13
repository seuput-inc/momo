//! Dedicated Claude key edits from the page and the paired host service share one intent per profile and provider.
//! A replacement or deletion supersedes an outstanding entitlement read. Once an edit starts, its
//! models.yml write and stock's receipt must both finish before the next key edit starts.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex};

use momo_base::relock::Relock;
use serde_json::{Value, json};

use super::{STOCK_TIMEOUT, StockLane, claude_key_id};
use crate::fs::order::js_trim;
use crate::server::Fault;

#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    account: Option<String>,
    provider: String,
}

static INTENTS: LazyLock<Mutex<HashMap<Key, Arc<()>>>> = LazyLock::new(Mutex::default);
static WRITES: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub(in crate::models) struct Intent {
    key: Key,
    token: Arc<()>,
}

impl Intent {
    pub(in crate::models) fn start(id: Option<&str>) -> Option<Self> {
        Self::for_account(None, id)
    }

    /// Called on admission, before the request future can yield or be polled out of order.
    pub(in crate::models) fn for_account(account: Option<&str>, id: Option<&str>) -> Option<Self> {
        let provider = id.filter(|id| claude_key_id(id))?.to_owned();
        let key = Key {
            account: account.map(str::to_owned),
            provider,
        };
        let token = Arc::new(());
        INTENTS.relock().insert(key.clone(), token.clone());
        Some(Self { key, token })
    }

    async fn begin(&self) -> Result<tokio::sync::MutexGuard<'static, ()>, Fault> {
        let guard = WRITES.lock().await;
        if !INTENTS
            .relock()
            .get(&self.key)
            .is_some_and(|token| Arc::ptr_eq(token, &self.token))
        {
            return Err(Fault::new("changed_on_disk", "Provider changed"));
        }
        Ok(guard)
    }
}

impl Drop for Intent {
    fn drop(&mut self) {
        let mut intents = INTENTS.relock();
        if intents
            .get(&self.key)
            .is_some_and(|token| Arc::ptr_eq(token, &self.token))
        {
            intents.remove(&self.key);
        }
    }
}

async fn receipt(lane: &StockLane, method: &'static str, params: Value) -> Result<(), Fault> {
    crate::stock::request_in_process(&lane.events, &lane.host, method, &params, STOCK_TIMEOUT)
        .await
        .map(drop)
}

async fn forget(lane: &StockLane, dir: &Path, id: &str) -> Result<(), Fault> {
    receipt(
        lane,
        "models.keyReceiptForget",
        json!({"dir":dir,"provider":id}),
    )
    .await
}

pub(in crate::models) async fn delete(
    lane: &StockLane,
    dir: &Path,
    id: &str,
    intent: Option<Intent>,
) -> Result<(), Fault> {
    let Some(intent) = intent else {
        return super::delete(lane, dir, id).await;
    };
    let _write = intent.begin().await?;
    super::delete(lane, dir, id).await?;
    forget(lane, dir, id).await
}

#[derive(serde::Deserialize)]
#[serde(tag = "action", rename_all = "camelCase")]
enum Registration {
    Keep,
    Forget,
    Register { models: Vec<Value> },
}

pub(in crate::models) async fn upsert(
    lane: &StockLane,
    dir: &Path,
    mut input: Value,
    only: bool,
    intent: Option<Intent>,
) -> Result<bool, Fault> {
    let Some(intent) = intent else {
        return super::upsert(lane, dir, &input, only).await;
    };
    let id = &intent.key.provider;
    // Use the live bridge's read-only entitlement check in the worker. The check
    // must not hold the serial stock queue or the write lock against a deletion.
    let registration = if input["clearApiKey"] == true {
        Registration::Forget
    } else {
        let probe = json!({
            "id":id, "api":input["api"], "baseUrl":input["baseUrl"], "auth":input["auth"],
            "hasApiKey":input["hasApiKey"], "apiKey":input["apiKey"], "onlyIfAbsent":only,
        });
        let offered = crate::stock::request_in_process(
            &lane.events,
            &lane.host,
            "models.claudeOffers",
            &probe,
            STOCK_TIMEOUT,
        )
        .await
        .map_err(|_| Fault::new("source_unavailable", "Claude model list unavailable"))?;
        serde_json::from_value(offered).map_err(Fault::internal)?
    };
    let clear = matches!(registration, Registration::Forget);
    let mut confirmation = None;
    if let Registration::Register { models } = registration {
        if models.is_empty() {
            return Err(Fault::new(
                "source_unavailable",
                "Claude returned no available models",
            ));
        }
        let key = js_trim(input["apiKey"].as_str().unwrap_or_default());
        confirmation = Some(json!({
            "dir":dir,"provider":id,"confirmedAt":crate::clock::wall_ms(),
            "fingerprint":crate::sha256_hex(key.as_bytes()),
            "models":models.iter().map(|row| &row["id"]).collect::<Vec<_>>()
        }));
        input["models"] = Value::Array(models);
    }
    let _write = intent.begin().await?;
    let wrote = super::save_provider(lane, dir, &input, only, confirmation.is_some()).await?;
    if wrote {
        if let Some(params) = confirmation {
            receipt(lane, "models.keyReceiptRegister", params).await?;
        } else if clear {
            forget(lane, dir, id).await?;
        }
    }
    Ok(wrote)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn two_accounts_can_confirm_the_same_named_key_independently() {
        let start =
            |account| Intent::for_account(Some(account), Some("anthropic-api-key")).unwrap();
        let a = start("acc_a");
        let b = start("acc_b");
        let replacement = start("acc_b");
        drop(a.begin().await.unwrap());
        assert_eq!(b.begin().await.unwrap_err().code, "changed_on_disk");
        drop(replacement.begin().await.unwrap());
    }

    #[tokio::test]
    async fn stale_probes_never_enter_the_write_and_deletion_does_not_revive_them() {
        let start = || Intent::start(Some("anthropic-api-key-774")).unwrap();
        assert!(Intent::start(Some("other")).is_none());
        let stale = start();
        let newer = start();
        assert_eq!(stale.begin().await.unwrap_err().code, "changed_on_disk");
        drop(stale);
        let writing = newer.begin().await.unwrap();
        let late = start();
        let delete = start();
        assert!(WRITES.try_lock().is_err());
        drop(writing);
        drop(newer);
        drop(delete.begin().await.unwrap());
        drop(delete);
        assert_eq!(late.begin().await.unwrap_err().code, "changed_on_disk");
    }
}
