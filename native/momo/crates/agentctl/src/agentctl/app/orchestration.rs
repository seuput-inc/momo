//! `orchestration.get` and `orchestration.set`: Settings › Orchestration for an agent. Each role's model pool (the
//! coordinator, Worker, Review, Fast helper, Design, Image generation and Home repo curator) with every model's reasoning effort (`auto` included), the
//! automatic fallback, and the switch to another account on a usage limit; on this computer or on a paired one. Both
//! go through the core's own `accounts:list`, `orchestration:get` and `orchestration:update` (`AppPorts.accounts`),
//! so the core validates and clamps what is written exactly as it does for the Settings page.

use serde_json::{Map, Value, json};

use super::control::{ActionResult, Ctx, refusal};
use super::ports::AppPorts;
use super::schema::Args;
use super::text::{records, str_arg, text_of};
use crate::accounts::models::supports_auto;
use crate::server::Fault;

const ACCOUNTS_LIST: &str = "accounts:list";
const ORCHESTRATION_GET: &str = "orchestration:get";
const ORCHESTRATION_UPDATE: &str = "orchestration:update";

/// Only these roles can be restored on a tab. Settings also lists the home repo curator.
pub const ROLES: [(&str, &str); 6] = crate::accounts::OrchestrationConfig::ROLES;

/// How many models of one account `orchestration.get` lists unless `account` names it.
const MODELS_SHOWN: usize = 25;

type Done = Result<ActionResult, Fault>;

/// The computer asked for: `device` as given, else the one the caller's session runs on (`None`: this one).
fn target<P: AppPorts>(ctx: &Ctx<P>, args: &Args) -> Option<String> {
    str_arg(args, "device")
        .map(str::to_owned)
        .or_else(|| ctx.device().map(str::to_owned))
}

fn on_text(device: Option<&str>) -> String {
    match device {
        Some(device) if device != "local" => format!(" on {device}"),
        _ => " on this computer".to_owned(),
    }
}

async fn read<P: AppPorts>(ctx: &Ctx<P>, device: Option<&str>) -> Result<(Value, Value), Fault> {
    let accounts = ctx.accounts(ACCOUNTS_LIST, Vec::new(), device).await?;
    let orchestration = ctx.accounts(ORCHESTRATION_GET, Vec::new(), device).await?;
    Ok((accounts, orchestration))
}

fn accounts_of(list: &Value) -> Vec<&Map<String, Value>> {
    records(list.get("accounts"))
}

fn backend_text(backend: Option<&Value>) -> String {
    match backend {
        Some(Value::Object(fields)) => {
            let kind = text_of(fields.get("kind"));
            match fields.get("provider").and_then(Value::as_str) {
                Some(provider) => format!("{kind}/{provider}"),
                None => kind.to_owned(),
            }
        }
        Some(Value::String(text)) => text.clone(),
        _ => String::new(),
    }
}

fn efforts_of(model: &Map<String, Value>) -> Vec<&str> {
    model
        .get("reasoningEfforts")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect()
}

fn answers_to(model: &Map<String, Value>, id: &str) -> bool {
    text_of(model.get("id")) == id
        || model
            .get("aliases")
            .and_then(Value::as_array)
            .is_some_and(|aliases| aliases.iter().any(|alias| alias.as_str() == Some(id)))
}

fn models_of(account: &Map<String, Value>) -> Vec<&Map<String, Value>> {
    records(account.get("cachedModels"))
}

/// The cached model a role reference names (`clamp_model_ref_effort` in the account store).
fn model_of<'a>(
    accounts: &'a [&'a Map<String, Value>],
    reference: &Map<String, Value>,
) -> Option<&'a Map<String, Value>> {
    let account = accounts
        .iter()
        .find(|account| text_of(account.get("id")) == text_of(reference.get("accountId")))?;
    let sub = reference.get("subProvider").and_then(Value::as_str);
    models_of(account).into_iter().find(|model| {
        answers_to(model, text_of(reference.get("modelId")))
            && (sub.is_none() || model.get("subProvider").and_then(Value::as_str) == sub)
    })
}

/// `accountId:modelId`, or `accountId:subProvider/modelId` for a model an aggregator serves: what `orchestration.set`
/// takes back.
fn reference_id(reference: &Map<String, Value>) -> String {
    let account = text_of(reference.get("accountId"));
    let model = text_of(reference.get("modelId"));
    match reference.get("subProvider").and_then(Value::as_str) {
        Some(sub) if !sub.is_empty() => format!("{account}:{sub}/{model}"),
        _ => format!("{account}:{model}"),
    }
}

fn reference_text(accounts: &[&Map<String, Value>], reference: &Map<String, Value>) -> String {
    let mut notes: Vec<String> = Vec::new();
    match accounts
        .iter()
        .find(|account| text_of(account.get("id")) == text_of(reference.get("accountId")))
    {
        Some(account) => {
            notes.push(format!("\"{}\"", text_of(account.get("label"))));
            if account.get("enabled") == Some(&Value::Bool(false)) {
                notes.push("account disabled".into());
            }
        }
        None => notes.push("account gone".into()),
    }
    let adjustable =
        model_of(accounts, reference).is_some_and(|model| supports_auto(&efforts_of(model)));
    match reference.get("effort").and_then(Value::as_str) {
        Some(effort) => notes.push(format!("effort {effort}")),
        None if adjustable => notes.push("effort auto".into()),
        None => {}
    }
    if let Some(speed) = reference.get("speed").and_then(Value::as_str)
        && speed != "standard"
    {
        notes.push(speed.to_owned());
    }
    format!("{} ({})", reference_id(reference), notes.join(", "))
}

/// The first entry stays in the role's own field; further ones follow in `roleAlternates[role]`
/// (`roleModels` of `shared/orchestration.ts`).
fn role_models(config: &Map<String, Value>, role: &str) -> Vec<Map<String, Value>> {
    let mut models: Vec<Map<String, Value>> = config
        .get(role)
        .and_then(Value::as_object)
        .into_iter()
        .cloned()
        .collect();
    models.extend(
        records(
            config
                .get("roleAlternates")
                .and_then(|alternates| alternates.get(role)),
        )
        .into_iter()
        .cloned(),
    );
    models
}

/// `withRoleModels` of `shared/orchestration.ts`.
fn set_role_models(config: &mut Map<String, Value>, role: &str, models: Vec<Map<String, Value>>) {
    let mut models = models.into_iter();
    match models.next() {
        Some(first) => config.insert(role.to_owned(), Value::Object(first)),
        None => config.remove(role),
    };
    let rest: Vec<Value> = models.map(Value::Object).collect();
    let mut alternates = config
        .get("roleAlternates")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if rest.is_empty() {
        alternates.remove(role);
    } else {
        alternates.insert(role.to_owned(), Value::Array(rest));
    }
    if alternates.is_empty() {
        config.remove("roleAlternates");
    } else {
        config.insert("roleAlternates".into(), Value::Object(alternates));
    }
}

fn chain_text(accounts: &[&Map<String, Value>], chain: Option<&Value>) -> String {
    let refs = records(chain);
    if refs.is_empty() {
        return "(empty)".into();
    }
    refs.iter()
        .map(|reference| reference_text(accounts, reference))
        .collect::<Vec<_>>()
        .join(" → ")
}

fn describe(
    list: &Value,
    answer: &Value,
    device: Option<&str>,
    catalog: Option<Option<&str>>,
) -> String {
    let mut accounts = accounts_of(list);
    let empty = Map::new();
    let config = answer
        .get("config")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let mut lines = vec![format!(
        "Orchestration{} (revision {}). Role pools rotate by usage. An empty image pool uses ChatGPT or Antigravity subscriptions. The curator uses local rules when empty or unavailable. Other empty roles follow the calling session.",
        on_text(device),
        answer.get("revision").and_then(Value::as_u64).unwrap_or(0)
    )];
    lines.push("Roles:".into());
    for (role, name) in crate::accounts::OrchestrationConfig::settings_roles() {
        let pool = role_models(config, role);
        let shown = if pool.is_empty() {
            "(empty)".to_owned()
        } else {
            pool.iter()
                .map(|reference| reference_text(&accounts, reference))
                .collect::<Vec<_>>()
                .join("; ")
        };
        lines.push(format!("- {role} ({name}): {shown}"));
    }
    let fallback = config
        .get("fallback")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let triggers: Vec<&str> = fallback
        .get("triggers")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    lines.push(format!(
        "Automatic fallback: {}; triggers: {}",
        if fallback.get("enabled") == Some(&Value::Bool(true)) {
            "on"
        } else {
            "off"
        },
        if triggers.is_empty() {
            "none".to_owned()
        } else {
            triggers.join(", ")
        }
    ));
    lines.push(format!(
        "- default chain: {}",
        chain_text(&accounts, fallback.get("defaultChain"))
    ));
    if let Some(chains) = fallback.get("roleChains").and_then(Value::as_object) {
        for (role, chain) in chains {
            lines.push(format!(
                "- {role} chain: {}",
                chain_text(&accounts, Some(chain))
            ));
        }
    }
    lines.push(format!(
        "Switch to another account on a usage limit: {}",
        if config.get("rotateOnUsageLimit") == Some(&Value::Bool(true)) {
            "on"
        } else {
            "off"
        }
    ));
    let Some(only_account) = catalog else {
        return lines.join("\n");
    };
    lines.push(String::new());
    if accounts.is_empty() {
        lines.push(
            "No account is registered here (the person adds one in Settings › Accounts).".into(),
        );
        return lines.join("\n");
    }
    lines.push("Accounts and their models (name a model as accountId:modelId in orchestration.set; efforts in [ ], auto where the model has several):".into());
    // Only the presentation catalog is sorted. Role pools and fallback chains keep their priority.
    accounts.sort_by_cached_key(|account| {
        let backend = account.get("backend");
        let provider = backend
            .and_then(|value| serde_json::from_value(value.clone()).ok())
            .map(crate::agent::backend_display_name)
            .map_or_else(|| backend_text(backend), str::to_owned);
        (
            provider.to_lowercase(),
            text_of(account.get("label")).to_lowercase(),
            text_of(account.get("id")),
        )
    });
    for account in accounts
        .iter()
        .filter(|account| only_account.is_none_or(|id| text_of(account.get("id")) == id))
    {
        let models = models_of(account);
        let limit = if only_account.is_some() {
            models.len()
        } else {
            MODELS_SHOWN
        };
        let mut named: Vec<String> = models
            .iter()
            .take(limit)
            .map(|model| {
                let id = match model.get("subProvider").and_then(Value::as_str) {
                    Some(sub) if !sub.is_empty() => format!("{sub}/{}", text_of(model.get("id"))),
                    _ => text_of(model.get("id")).to_owned(),
                };
                let efforts = efforts_of(model);
                if efforts.is_empty() {
                    id
                } else {
                    format!(
                        "{id} [{}{}]",
                        efforts.join("|"),
                        if supports_auto(&efforts) && !efforts.contains(&"auto") {
                            "|auto"
                        } else {
                            ""
                        }
                    )
                }
            })
            .collect();
        if models.len() > limit {
            named.push(format!(
                "… {} more (account: \"{}\" lists them all)",
                models.len() - limit,
                text_of(account.get("id"))
            ));
        }
        lines.push(format!(
            "- {} \"{}\" ({}{}): {}",
            text_of(account.get("id")),
            text_of(account.get("label")),
            backend_text(account.get("backend")),
            if account.get("enabled") == Some(&Value::Bool(false)) {
                ", disabled"
            } else {
                ""
            },
            if named.is_empty() {
                "no model listed yet".to_owned()
            } else {
                named.join(", ")
            }
        ));
    }
    lines.join("\n")
}

pub async fn h_refresh_models<P: AppPorts>(ctx: Ctx<P>, args: Args) -> Done {
    let device = target(&ctx, &args);
    let answer = ctx
        .accounts(
            "accounts:verify",
            vec![json!({"refreshCatalogs": true})],
            device.as_deref(),
        )
        .await?;
    let count = answer["scheduled"]
        .as_u64()
        .ok_or_else(|| refusal("The computer did not accept the model catalog refresh."))?;
    let on = on_text(device.as_deref());
    let noun = if count == 1 { "account" } else { "accounts" };
    Ok(ActionResult::text(format!(
        "Scheduled model catalog refresh for {count} {noun}{on}."
    )))
}

pub async fn h_orchestration_get<P: AppPorts>(ctx: Ctx<P>, args: Args) -> Done {
    let device = target(&ctx, &args);
    let (list, answer) = read(&ctx, device.as_deref()).await?;
    Ok(ActionResult::text(describe(
        &list,
        &answer,
        device.as_deref(),
        Some(str_arg(&args, "account")),
    )))
}

/// A reference from `accountId:modelId` (or `accountId:subProvider/modelId`), checked against that account's models;
/// what the pool or chain already held of it (speed, effort) is kept.
fn parse_reference(
    accounts: &[&Map<String, Value>],
    spec: &str,
    held: &[Map<String, Value>],
) -> Result<Map<String, Value>, Fault> {
    let Some((account_id, model)) = spec
        .split_once(':')
        .filter(|(a, m)| !a.is_empty() && !m.is_empty())
    else {
        return Err(refusal(format!(
            "\"{spec}\" is no model: write accountId:modelId (orchestration.get lists both)."
        )));
    };
    let Some(account) = accounts
        .iter()
        .find(|account| text_of(account.get("id")) == account_id)
    else {
        return Err(refusal(format!(
            "No account \"{account_id}\" here. Accounts: {}.",
            accounts
                .iter()
                .map(|account| format!(
                    "{} \"{}\"",
                    text_of(account.get("id")),
                    text_of(account.get("label"))
                ))
                .collect::<Vec<_>>()
                .join(", ")
        )));
    };
    let models = models_of(account);
    let found = models
        .iter()
        .find(|row| answers_to(row, model))
        .map(|row| (text_of(row.get("id")).to_owned(), row))
        .or_else(|| {
            let (sub, id) = model.split_once('/')?;
            models
                .iter()
                .find(|row| {
                    row.get("subProvider").and_then(Value::as_str) == Some(sub)
                        && answers_to(row, id)
                })
                .map(|row| (text_of(row.get("id")).to_owned(), row))
        });
    let mut reference = Map::new();
    reference.insert("accountId".into(), json!(account_id));
    match found {
        Some((id, row)) => {
            reference.insert("modelId".into(), json!(id));
            if let Some(sub) = row.get("subProvider").and_then(Value::as_str) {
                reference.insert("subProvider".into(), json!(sub));
            }
        }
        None if models.is_empty() => {
            reference.insert("modelId".into(), json!(model));
        }
        None => {
            return Err(refusal(format!(
                "Account \"{account_id}\" has no model \"{model}\" (orchestration.get with account: \"{account_id}\" lists its models)."
            )));
        }
    }
    let same = |other: &Map<String, Value>| {
        text_of(other.get("accountId")) == text_of(reference.get("accountId"))
            && text_of(other.get("modelId")) == text_of(reference.get("modelId"))
            && other.get("subProvider").and_then(Value::as_str)
                == reference.get("subProvider").and_then(Value::as_str)
    };
    if let Some(before) = held.iter().find(|other| same(other)) {
        for key in ["speed", "effort"] {
            if let Some(value) = before.get(key) {
                reference.insert(key.into(), value.clone());
            }
        }
    }
    Ok(reference)
}

fn parse_list(
    accounts: &[&Map<String, Value>],
    specs: &[Value],
    held: &[Map<String, Value>],
) -> Result<Vec<Map<String, Value>>, Fault> {
    specs
        .iter()
        .filter_map(Value::as_str)
        .map(|spec| parse_reference(accounts, spec.trim(), held))
        .collect()
}

/// Sets `effort` on every reference, refusing a level its model does not offer (`off` is left to the core, which
/// keeps it where the backend can turn thinking off).
fn apply_effort(
    accounts: &[&Map<String, Value>],
    pool: &mut [Map<String, Value>],
    effort: &str,
) -> Result<(), Fault> {
    for reference in pool.iter_mut() {
        if effort == "default" {
            reference.remove("effort");
            continue;
        }
        if let Some(model) = model_of(accounts, reference) {
            let efforts = efforts_of(model);
            let offered = if effort == "auto" {
                supports_auto(&efforts)
            } else {
                effort == "off" || efforts.contains(&effort)
            };
            if !offered {
                return Err(refusal(format!(
                    "{} offers no effort \"{effort}\"{}.",
                    reference_id(reference),
                    if efforts.is_empty() {
                        " (its effort is fixed)".to_owned()
                    } else {
                        format!(
                            "; it offers {}{}",
                            efforts.join(", "),
                            if supports_auto(&efforts) {
                                ", auto"
                            } else {
                                ""
                            }
                        )
                    }
                )));
            }
        }
        reference.insert("effort".into(), json!(effort));
    }
    Ok(())
}

pub async fn h_orchestration_set<P: AppPorts>(ctx: Ctx<P>, args: Args) -> Done {
    let role = str_arg(&args, "role");
    let models = args.get("models").and_then(Value::as_array);
    let effort = str_arg(&args, "effort").map(str::trim);
    let chain = args.get("fallbackChain").and_then(Value::as_array);
    if role == Some("curator") && chain.is_some() {
        return Err(refusal(
            "The curator falls back to local rules and has no fallback chain.",
        ));
    }
    let changes_role = models.is_some() || effort.is_some();
    if role.is_none() && changes_role {
        return Err(refusal(
            "models and effort change one role's pool: name its role.",
        ));
    }
    if !changes_role
        && chain.is_none()
        && ["fallback", "fallbackTriggers", "rotateOnUsageLimit"]
            .iter()
            .all(|key| !args.contains_key(*key))
    {
        return Err(refusal(
            "Nothing to change: give models or effort with role, fallback, fallbackTriggers, fallbackChain or rotateOnUsageLimit.",
        ));
    }
    let device = target(&ctx, &args);
    let (list, answer) = read(&ctx, device.as_deref()).await?;
    let accounts = accounts_of(&list);
    let mut config = answer
        .get("config")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut said: Vec<String> = Vec::new();
    if let Some(role) = role.filter(|_| changes_role) {
        let held = role_models(&config, role);
        let mut pool = match models {
            Some(specs) => parse_list(&accounts, specs, &held)?,
            None => held.clone(),
        };
        if pool.is_empty() && effort.is_some() && models.is_none() {
            return Err(refusal(format!(
                "The {role} role has no model to set the effort of: give models too."
            )));
        }
        if let Some(effort) = effort {
            apply_effort(&accounts, &mut pool, effort)?;
        }
        set_role_models(&mut config, role, pool);
        said.push(role.to_owned());
    }
    let mut fallback = config
        .get("fallback")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if let Some(enabled) = args.get("fallback").and_then(Value::as_bool) {
        fallback.insert("enabled".into(), json!(enabled));
        said.push(format!("fallback {}", if enabled { "on" } else { "off" }));
    }
    if let Some(triggers) = args.get("fallbackTriggers") {
        fallback.insert("triggers".into(), triggers.clone());
        said.push("fallback triggers".into());
    }
    if let Some(specs) = chain {
        match role {
            Some(role) => {
                let mut chains = fallback
                    .get("roleChains")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                let held: Vec<Map<String, Value>> =
                    records(chains.get(role)).into_iter().cloned().collect();
                let parsed = parse_list(&accounts, specs, &held)?;
                if parsed.is_empty() {
                    chains.remove(role);
                } else {
                    chains.insert(
                        role.to_owned(),
                        Value::Array(parsed.into_iter().map(Value::Object).collect()),
                    );
                }
                fallback.insert("roleChains".into(), Value::Object(chains));
                said.push(format!("{role} fallback chain"));
            }
            None => {
                let held: Vec<Map<String, Value>> = records(fallback.get("defaultChain"))
                    .into_iter()
                    .cloned()
                    .collect();
                let parsed = parse_list(&accounts, specs, &held)?;
                fallback.insert(
                    "defaultChain".into(),
                    Value::Array(parsed.into_iter().map(Value::Object).collect()),
                );
                said.push("default fallback chain".into());
            }
        }
    }
    for (key, default) in [
        ("enabled", json!(false)),
        ("triggers", json!([])),
        ("defaultChain", json!([])),
        ("roleChains", json!({})),
    ] {
        fallback.entry(key).or_insert(default);
    }
    config.insert("fallback".into(), Value::Object(fallback));
    if let Some(rotate) = args.get("rotateOnUsageLimit").and_then(Value::as_bool) {
        config.insert("rotateOnUsageLimit".into(), json!(rotate));
        said.push(format!(
            "switch accounts on a usage limit {}",
            if rotate { "on" } else { "off" }
        ));
    }
    let mut update = json!({ "config": config });
    if let Some(revision) = answer.get("revision").filter(|value| value.is_u64()) {
        update["expectedRevision"] = revision.clone();
    }
    let saved = ctx
        .accounts(ORCHESTRATION_UPDATE, vec![update], device.as_deref())
        .await?;
    if saved.get("ok") != Some(&Value::Bool(true)) {
        let error = text_of(saved.get("error"));
        return Err(refusal(match error {
            "revision_conflict" => "Orchestration changed meanwhile (Settings or another agent): read it again with orchestration.get and retry.".to_owned(),
            "unsupported_level" => "A model in this change does not offer the effort auto.".to_owned(),
            "" => "The orchestration settings were not saved.".to_owned(),
            other => format!("The orchestration settings were not saved: {other}."),
        }));
    }
    let shown = json!({ "config": saved.get("config").cloned().unwrap_or(Value::Null), "revision": saved.get("revision").cloned().unwrap_or(Value::Null) });
    let on = on_text(device.as_deref());
    let what = said.join(", ");
    Ok(ActionResult::changed(
        format!(
            "Saved {what}{on}. Now:\n{}",
            describe(&list, &shown, device.as_deref(), None)
        ),
        format!("Orchestration{on}"),
        format!(
            "오케스트레이션{}",
            device
                .as_deref()
                .filter(|device| *device != "local")
                .map_or(String::new(), |device| format!(" ({device})"))
        ),
        what,
    ))
}
