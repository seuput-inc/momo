//! The models a running omp offers, kept on its account (was `maybeSyncOmpCatalog` and the models observer of
//! `src/main`). Every place that lists models without a session (the picker of a tab not started yet, the role editor,
//! a switch to another account) reads the account's saved list, so an omp tab saves what stock reports: once when the
//! account's first omp is ready, and again with each list a page asks for.

use std::cell::RefCell;
use std::collections::HashSet;
use std::time::Duration;

use serde_json::{Value, json};

use super::state::{Ctx, Entry};
use crate::accounts::{AccountRegistry, types::AccountModelDescriptor};
use crate::sidecar::{LocalCommand, LocalLane};

thread_local! {
    /// The accounts whose list was saved, or is being read, on this version of OMP.
    static SAVED: RefCell<HashSet<Option<String>>> = RefCell::default();
}

/// A shared host profile takes its extension models from the next ready session.
pub(super) fn omp_updated() {
    SAVED.with_borrow_mut(HashSet::clear);
}

/// The omp session a list is asked from. An account switch while stock answers makes the list another account's.
#[derive(Clone)]
pub(super) struct Source {
    account: Option<String>,
    generation: u64,
    lane: LocalLane,
}

fn local_omp(entry: &Entry) -> bool {
    entry.device.is_none()
        && !entry.hosted_view
        && entry.local_lane.is_some()
        && entry
            .backend
            .as_ref()
            .is_none_or(|backend| backend.kind() == crate::agent::BackendKind::Omp)
}

pub(super) fn source(entry: &Entry) -> Option<Source> {
    (local_omp(entry) && !entry.switching_backend).then_some(Source {
        account: entry.account_id.clone(),
        generation: entry.switch_gen,
        lane: entry.local_lane.clone()?,
    })
}

/// Stock's model rows as an account keeps them. Stock carries a model's effort list in `thinking.efforts`.
fn rows(models: &Value) -> Vec<AccountModelDescriptor> {
    let text = |value: &Value| {
        value
            .as_str()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    };
    models
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|model| {
            let id = text(&model["id"]).filter(|id| id != "@default")?;
            let provider = text(&model["provider"])?;
            let reasoning = model["reasoning"] == true;
            let efforts = model["thinking"]["efforts"]
                .as_array()
                .filter(|_| reasoning)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .filter(|effort| !matches!(*effort, "" | "auto"))
                .map(str::to_owned)
                .collect();
            Some(AccountModelDescriptor {
                name: text(&model["name"]).unwrap_or_else(|| id.clone()),
                sub_provider: text(&model["subProvider"]).or_else(|| Some(provider.clone())),
                id,
                provider,
                reasoning,
                reasoning_efforts: efforts,
                context_window: model["contextWindow"].as_f64().map(|tokens| tokens as u64),
                service_tiers: None,
                speed_modes: Vec::new(),
                aliases: Vec::new(),
            })
        })
        .collect()
}

/// Save the list `source` answered. Whether its account holds it now.
pub(super) async fn save(ctx: &Ctx, tab: &str, source: &Source, models: &Value) -> bool {
    let rows = rows(models);
    if rows.is_empty() {
        return false;
    }
    let Some(owner) = ctx.with(|pool| {
        let entry = pool.entry(tab)?;
        (!entry.switching_backend
            && entry.switch_gen == source.generation
            && entry.account_id == source.account
            && entry.local_lane.as_ref()?.same_lane(&source.lane))
        .then(|| pool.accounts_override.clone())
    }) else {
        return false;
    };
    let registry = owner.unwrap_or_else(crate::accounts::shared_registry);
    let account = source.account.clone();
    let write = move |registry: &AccountRegistry| {
        registry.sync_omp_models_for_account_detailed(account.as_deref(), rows)
    };
    match tokio::task::spawn_blocking(move || write(&registry)).await {
        Ok(Ok((matched, _))) => matched,
        Ok(Err(error)) => {
            eprintln!("momo-core: omp model list: {error}");
            false
        }
        Err(_) => false,
    }
}

/// A tab of this computer is ready. Whether it runs omp.
pub(super) fn ready(ctx: &Ctx, tab: &str) -> bool {
    let Some(source) = ctx.with(|pool| {
        pool.desktop.as_ref()?;
        let registry = pool.accounts_override.clone();
        let entry = pool.entry_mut(tab).filter(|entry| local_omp(entry))?;
        if entry.page.omp_catalog.is_none() {
            let lease = registry
                .unwrap_or_else(crate::accounts::shared_registry)
                .hold_omp_catalog(entry.account_id.clone());
            // A refresh may have replaced the previous session's list after its last tab closed.
            if std::sync::Arc::strong_count(&lease) == 1 {
                SAVED.with_borrow_mut(|saved| saved.remove(&entry.account_id));
            }
            entry.page.omp_catalog = Some(lease);
        }
        source(entry)
    }) else {
        return false;
    };
    if !SAVED.with_borrow_mut(|saved| saved.insert(source.account.clone())) {
        return true;
    }
    let (ctx, tab) = (ctx.clone(), tab.to_owned());
    super::spawn(async move {
        let answer = source
            .lane
            .command(
                LocalCommand::internal(json!({"type":"get_available_models"})),
                Duration::from_secs(30),
            )
            .await;
        let saved = match answer {
            Ok(Some(response)) if response["success"] == true => {
                save(&ctx, &tab, &source, &response["data"]["models"]).await
            }
            _ => false,
        };
        // Nothing was kept, so the account's next omp tries again.
        if !saved {
            SAVED.with_borrow_mut(|saved| saved.remove(&source.account));
        }
    });
    true
}

#[cfg(test)]
fn raw_models() -> Value {
    json!([
        {"id":"@default","provider":"anthropic"},
        {"id":"model-a","name":" Model A ","provider":"openai-codex","reasoning":true,"contextWindow":272_000,
            "thinking":{"efforts":["auto","low","high",""]}},
        {"id":"model-b","provider":"google","thinking":{"efforts":["high"]}},
        {"id":" ","provider":"google"},
        {"id":"model-c"}
    ])
}

#[test]
fn stock_rows_keep_their_provider_and_efforts() {
    let rows = rows(&raw_models());
    assert_eq!(
        json!(rows),
        json!([
            {"id":"model-a","name":"Model A","provider":"openai-codex","subProvider":"openai-codex","reasoning":true,
                "reasoningEfforts":["low","high"],"contextWindow":272_000},
            {"id":"model-b","name":"model-b","provider":"google","subProvider":"google","reasoning":false}
        ])
    );
}

#[tokio::test]
async fn a_list_is_kept_on_the_account_that_answered_it_only() {
    let (profile, ctx) = super::desktop_resume::test_desktop();
    let registry = crate::accounts::registry_for_dir(profile.path());
    let account = registry
        .add_omp(crate::accounts::AddOmpRequest {
            label: "work".into(),
            mode: crate::accounts::OmpAddMode::Isolated,
        })
        .account
        .unwrap();
    let name = "model-catalog";
    let _requests = crate::sidecar::register_test_command_lane(name);
    ctx.name_lane("held", Some(name.into()));
    ctx.with(|pool| {
        pool.accounts_override = Some(registry.clone());
        let entry = pool.entry_mut("held").unwrap();
        entry.backend = Some(crate::agent::BackendId::Omp);
        entry.account_id = Some(account.id.clone());
    });
    let asked = ctx.with(|pool| source(pool.entry("held").unwrap()).unwrap());
    let ids = || {
        let list = registry.list().unwrap();
        let saved = list.accounts.iter().find(|a| a.id == account.id).unwrap();
        saved
            .cached_models
            .iter()
            .map(|model| model.id.clone())
            .collect::<Vec<_>>()
    };
    let before = ids();
    // The tab moved to another account while stock answered.
    ctx.with(|pool| pool.entry_mut("held").unwrap().switch_gen += 1);
    assert!(!save(&ctx, "held", &asked, &raw_models()).await);
    assert_eq!(ids(), before);
    ctx.with(|pool| pool.entry_mut("held").unwrap().switch_gen -= 1);
    assert!(!save(&ctx, "held", &asked, &json!([])).await);
    assert!(save(&ctx, "held", &asked, &raw_models()).await);
    assert_eq!(ids(), ["model-a", "model-b"]);
    crate::sidecar::unregister_test_lane(name);
}
