//! Image creation is independent of the calling chat's adapter. A metered account must be
//! named in the Image role, even on an explicit model override or quota retry.
use super::image_http::{self, Api, Error};
use super::tools::resolve_confined_path;
use super::types::{BackendId, DirectApiProvider as Provider, ProviderCliKind};
use crate::accounts::{AccountModelRef, AccountRegistry, AccountStatus, RegisteredAccount};
use crate::usage::{
    self,
    active::{codex_oauth, proxy_for},
    distribution, rotation,
};
use serde::Deserialize;
use serde_json::json;
use std::{
    path::Path,
    sync::{
        LazyLock,
        atomic::{AtomicU64, Ordering},
    },
};

mod files;
mod stock;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Arguments {
    prompt: String,
    output_path: Option<String>,
    size: Option<String>,
    aspect_ratio: Option<String>,
    #[serde(default)]
    reference_images: Vec<String>,
    model: Option<String>,
}

const AGY: BackendId = BackendId::ProviderCli(ProviderCliKind::Antigravity);
const CODEX: BackendId = BackendId::ProviderCli(ProviderCliKind::Codex);
pub const CHOOSE: &str = "Choose an image generation model in Settings › Orchestration and check that its account is signed in.";
const AUTH: &str = "Check the image account’s sign-in or API key.";
const UNSUPPORTED: &str = "This connection does not provide image generation.";
static NEXT: AtomicU64 = AtomicU64::new(0);

use image_http::error as route_error;

/// What `attempt` can make an image on (`image-routes.json`; the Image generation picker reads the same file):
/// any model of a route whose image comes from the service itself (ChatGPT's and an OpenAI key's hosted image
/// tool, Antigravity's own image model, an OpenAI-compatible images endpoint), only an image model where the model
/// itself makes it (a Gemini key, OpenRouter). Google AI Ultra and the other chat-only routes make none.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ImageRoutes {
    provider_cli: Vec<String>,
    direct_api: RouteKinds,
    omp: RouteKinds,
    image_model_ids: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RouteKinds {
    any_model: Vec<String>,
    image_model: Vec<String>,
}

/// Whether `momo_generate_image` can run `model` on an account of `backend` (`provider`: a profile's route).
pub fn can_generate(backend: BackendId, provider: Option<&str>, model: &str) -> bool {
    static ROUTES: LazyLock<ImageRoutes> = LazyLock::new(|| {
        serde_json::from_str(include_str!("image-routes.json")).expect("image generation routes")
    });
    let listed = |names: &[String], name: &str| names.iter().any(|n| n == name);
    let kinds = |kinds: &RouteKinds, name: &str| {
        let id = model.to_ascii_lowercase();
        listed(&kinds.any_model, name)
            || (listed(&kinds.image_model, name)
                && ROUTES.image_model_ids.iter().any(|part| id.contains(part)))
    };
    match backend {
        BackendId::ProviderCli(_) => listed(&ROUTES.provider_cli, backend.canonical_name()),
        BackendId::DirectApi(_) => kinds(&ROUTES.direct_api, backend.canonical_name()),
        BackendId::Omp => provider.is_some_and(|p| kinds(&ROUTES.omp, p)),
    }
}

/// The company a route belongs to (Google AI Ultra and Antigravity are both Google), as the picker groups them.
fn company(accounts: &[RegisteredAccount], route: &AccountModelRef) -> Option<String> {
    let account = accounts.iter().find(|a| a.id == route.account_id)?;
    Some(
        rotation::provider_key(if account.backend == BackendId::Omp {
            route.sub_provider.as_deref().unwrap_or("omp")
        } else {
            account.backend.canonical_name()
        })
        .to_owned(),
    )
}

/// Only a choice the person can fix in Settings › Orchestration points there. An unavailable service, a used-up
/// limit or a timeout says what happened and nothing else.
fn explain(error: &Error) -> String {
    if matches!(error.status, Some(400 | 401 | 403 | 404 | 422))
        || [AUTH, UNSUPPORTED].contains(&error.message)
    {
        format!("{} {CHOOSE}", error.message)
    } else {
        error.message.to_owned()
    }
}

fn account_model(account: &RegisteredAccount, id: &str) -> AccountModelRef {
    AccountModelRef {
        account_id: account.id.clone(),
        model_id: id.into(),
        sub_provider: account
            .cached_models
            .iter()
            .find(|model| model.answers_to(id))
            .and_then(|m| m.sub_provider.clone()),
        speed: Default::default(),
        effort: None,
    }
}

pub(crate) fn subscription(backend: BackendId, provider: Option<&str>) -> bool {
    matches!(backend, CODEX | AGY)
        || (backend == BackendId::Omp
            && matches!(provider, Some("openai-codex" | "antigravity-cli")))
}

fn matches_selector(
    selector: &str,
    model: &str,
    backend: BackendId,
    provider: Option<&str>,
) -> bool {
    if selector == model {
        return true;
    }
    // Keep identifiers containing a slash intact, including gateway model IDs.
    let Some((prefix, id)) = selector.split_once('/') else {
        return false;
    };
    id == model
        && (prefix == provider.unwrap_or(backend.canonical_name())
            || matches!(
                (backend, prefix),
                (CODEX, "openai-codex") | (AGY, "antigravity-cli")
            ))
}

fn routes(
    registry: &AccountRegistry,
    accounts: &[RegisteredAccount],
    requested: Option<&str>,
) -> Result<Vec<AccountModelRef>, String> {
    let config = registry.orchestration_get().map_err(|_| CHOOSE)?;
    let mut pool = config
        .config
        .role_models("image")
        .cloned()
        .collect::<Vec<_>>();
    for route in &mut pool {
        if let Some(account) = accounts.iter().find(|a| a.id == route.account_id)
            && account.backend == BackendId::Omp
            && route.sub_provider.is_none()
        {
            // A legacy unqualified entry must not authorize an arbitrary paid
            // provider when multiple registrations advertise the same id.
            let mut providers = account
                .cached_models
                .iter()
                .filter(|m| m.answers_to(&route.model_id))
                .map(rotation::model_provider);
            if let Some(provider) = providers.next()
                && providers.all(|other| other == provider)
            {
                route.sub_provider = Some(provider.to_owned());
            }
        }
    }
    // Only a genuinely empty pool lets the bridge use its original stock tool.
    if requested == Some("@stock") || (requested.is_none() && !pool.is_empty()) {
        return runnable(registry, accounts, pool);
    }
    if let Some(selector) = requested {
        let id = super::concrete_model(selector).ok_or(CHOOSE)?;
        pool.retain(|r| {
            accounts.iter().any(|account| {
                account.id == r.account_id
                    && matches_selector(id, &r.model_id, account.backend, r.sub_provider.as_deref())
            })
        });
        if !pool.is_empty() {
            return runnable(registry, accounts, pool);
        }
        return Ok(subscription_routes(accounts, Some(id), None));
    }
    Ok(subscription_defaults(registry, accounts))
}

/// A pool entry no image can come from (a chat model saved before the picker listed only image routes, or one
/// `orchestration.set` stored: Gemini on Google AI Ultra) stands for its company's subscriptions, so that Gemini
/// makes its image on Antigravity. With none of them signed in and nothing else in the pool, any ChatGPT or
/// Antigravity subscription makes it, as with an empty pool. Only subscriptions stand in: a billed key is used only
/// for its own pool entry.
fn runnable(
    registry: &AccountRegistry,
    accounts: &[RegisteredAccount],
    pool: Vec<AccountModelRef>,
) -> Result<Vec<AccountModelRef>, String> {
    let mut routes = Vec::new();
    let mut chat = Vec::new();
    for route in pool {
        match accounts.iter().find(|a| a.id == route.account_id) {
            Some(account)
                if !can_generate(
                    account.backend,
                    route.sub_provider.as_deref(),
                    &route.model_id,
                ) =>
            {
                chat.push(route);
            }
            _ => routes.push(route),
        }
    }
    let Some(first) = chat.first() else {
        return Ok(routes);
    };
    let companies = chat
        .iter()
        .map(|r| company(accounts, r))
        .collect::<Vec<_>>();
    let subscriptions = subscription_defaults(registry, accounts);
    let mut stand_ins = subscriptions
        .iter()
        .filter(|r| companies.contains(&company(accounts, r)))
        .cloned()
        .collect::<Vec<_>>();
    if stand_ins.is_empty() && routes.is_empty() {
        stand_ins = subscriptions;
    }
    for route in stand_ins {
        if !routes.contains(&route) {
            routes.push(route);
        }
    }
    if routes.is_empty() {
        return Err(format!(
            "{} cannot generate images, and no ChatGPT or Antigravity subscription is signed in to make them. {CHOOSE}",
            first.model_id
        ));
    }
    Ok(routes)
}

pub fn subscription_defaults(
    registry: &AccountRegistry,
    accounts: &[RegisteredAccount],
) -> Vec<AccountModelRef> {
    let coordinator = registry
        .orchestration_get()
        .ok()
        .and_then(|o| o.config.default_coordinator);
    subscription_routes(accounts, None, coordinator.as_ref())
}

/// Use the same account and role snapshot throughout a launch probe.
pub fn launch_subscriptions(
    config: &crate::accounts::OrchestrationConfig,
    accounts: &[RegisteredAccount],
) -> Vec<AccountModelRef> {
    subscription_routes(accounts, None, config.default_coordinator.as_ref())
}

/// A profile can have several subscription providers, even for one model id.
fn subscription_routes(
    accounts: &[RegisteredAccount],
    selector: Option<&str>,
    coordinator: Option<&AccountModelRef>,
) -> Vec<AccountModelRef> {
    let mut routes = Vec::new();
    for account in accounts {
        if selector.is_none() && matches!(account.backend, CODEX | AGY) {
            if let Some((id, _)) = account.default_model(coordinator) {
                routes.push(account_model(account, &id));
            }
            continue;
        }
        for row in &account.cached_models {
            let provider =
                (account.backend == BackendId::Omp).then(|| rotation::model_provider(row));
            if subscription(account.backend, provider)
                && super::concrete_model(&row.id).is_some()
                && selector.is_none_or(|s| {
                    row.answers_to(s) || matches_selector(s, &row.id, account.backend, provider)
                })
            {
                routes.push(AccountModelRef {
                    account_id: account.id.clone(),
                    model_id: row.id.clone(),
                    sub_provider: provider.map(str::to_owned),
                    speed: Default::default(),
                    effort: None,
                });
            }
        }
    }
    routes
}

fn direct(
    provider: Provider,
    model: &str,
    custom: Option<&str>,
) -> Result<(Api<'static>, String), Error> {
    let (api, default) = match provider {
        Provider::Google => (
            if model.trim_start_matches("models/").starts_with("imagen-") {
                Api::Imagen
            } else {
                Api::Gemini
            },
            "https://generativelanguage.googleapis.com/v1beta",
        ),
        Provider::OpenAi => (
            if image_http::gpt_image(model) || model.starts_with("dall-e-") {
                Api::Images
            } else {
                Api::Responses
            },
            "https://api.openai.com/v1",
        ),
        Provider::OpenAiCompatible => (Api::Images, custom.ok_or_else(|| route_error(CHOOSE))?),
        _ => return Err(route_error(UNSUPPORTED)),
    };
    let mut base = custom.unwrap_or(default).trim_end_matches('/');
    for suffix in [
        "/openai/chat/completions",
        "/chat/completions",
        "/responses",
        "/images/generations",
    ] {
        if let Some(root) = base.strip_suffix(suffix) {
            base = root;
            break;
        }
    }
    Ok((api, base.to_owned()))
}

async fn attempt(
    registry: &AccountRegistry,
    account: &RegisteredAccount,
    id: &str,
    provider: Option<&str>,
    args: &Arguments,
    refs: &[(&str, Vec<u8>)],
) -> Result<Vec<u8>, Error> {
    let tokens;
    let (api, base, key) = match account.backend {
        BackendId::Omp | AGY => {
            let provider = if account.backend == AGY {
                "antigravity-cli"
            } else {
                provider.ok_or_else(|| route_error(UNSUPPORTED))?
            };
            return stock::run(registry, account, provider, id, args, refs).await;
        }
        CODEX => {
            let session = registry
                .resolve_session(&account.id)
                .map_err(|_| route_error(AUTH))?;
            let home = session.isolated_env.get("CODEX_HOME").map(Path::new);
            let codex_oauth::CodexEnsureOutcome::Ready(auth) =
                codex_oauth::ensure_fresh(home, registry.user_data(), None).await
            else {
                return Err(route_error(AUTH));
            };
            tokens = auth;
            (
                Api::Codex {
                    account_id: tokens.account_id.as_deref(),
                },
                "https://chatgpt.com/backend-api/codex".into(),
                tokens.access_token,
            )
        }
        BackendId::DirectApi(provider) => {
            let custom = account.custom_base_url.as_deref();
            let (api, base) = direct(provider, id, custom)?;
            let key = registry
                .resolve_api_key_for(&account.id, account.backend, custom)
                .map_err(|_| route_error(AUTH))?;
            let key = match key {
                Some(key) => key,
                None if provider == Provider::OpenAiCompatible => String::new(),
                None => return Err(route_error(AUTH)),
            };
            (api, base, key)
        }
        _ => return Err(route_error(UNSUPPORTED)),
    };
    let proxy = proxy_for(registry.user_data(), &base).await;
    image_http::generate(image_http::Request {
        api,
        base_url: &base,
        key: &key,
        model: id,
        prompt: &args.prompt,
        size: args.size.as_deref(),
        aspect_ratio: args.aspect_ratio.as_deref(),
        references: refs,
        proxy: proxy.as_deref(),
    })
    .await
}

pub async fn generate(
    registry: &AccountRegistry,
    cwd: &Path,
    args: Arguments,
) -> Result<String, String> {
    let accounts = registry
        .list_with_catalog_refresh(false)
        .map_err(|_| CHOOSE)?
        .accounts;
    let mut candidates = routes(registry, &accounts, args.model.as_deref())?;
    if args.model.as_deref() == Some("@stock") && candidates.is_empty() {
        return Ok(json!({"useSubscription":true}).to_string());
    }
    let directory = cwd.to_owned();
    let (args, files) = tokio::task::spawn_blocking(move || {
        files::prepare(&directory, &args).map(|files| (args, files))
    })
    .await
    .map_err(|_| "Could not read the reference images.")??;
    let ready = |r: &AccountModelRef| {
        accounts.iter().any(|a| {
            a.id == r.account_id
                && a.enabled
                && a.status == AccountStatus::Ready
                && (a.backend != BackendId::Omp || r.sub_provider.is_some())
        })
    };
    candidates.retain(ready);
    // A 503 means the service took nothing, so a subscription the pool does not name may make the image instead.
    let mut spare = subscription_defaults(registry, &accounts);
    spare.retain(|r| ready(r) && !candidates.contains(r));
    let now = crate::clock::now_ms();
    let usage =
        usage::book_for_dir(registry.user_data()).overview(&accounts, Default::default(), now);
    let slot = NEXT.fetch_add(1, Ordering::Relaxed);
    let mut reason: Option<Error> = None;
    let mut unavailable = false;
    loop {
        let mut facts = candidates
            .iter()
            .map(|model| distribution::candidate_for(model, &usage.entries, now, 0.))
            .collect::<Vec<_>>();
        while let Some(index) = distribution::pick(Some("image"), None, slot, &facts) {
            facts.remove(index);
            let route = candidates.remove(index);
            let source = accounts
                .iter()
                .find(|a| a.id == route.account_id)
                .ok_or(CHOOSE)?;
            // Rotate subscription siblings here. Metered alternatives must go through
            // the outer loop so each account/model pair has explicit pool consent.
            let siblings = subscription(source.backend, route.sub_provider.as_deref());
            let mut req = rotation::Request {
                account_id: route.account_id,
                provider: if source.backend == BackendId::Omp {
                    route.sub_provider
                } else {
                    None
                },
                model: Some(route.model_id.clone()),
                phase: Some(rotation::RotationPhase::Spawn),
                exclude_account_ids: accounts
                    .iter()
                    .filter(|a| {
                        (!siblings && a.id != source.id)
                            || a.backend != source.backend
                            || a.custom_base_url != source.custom_base_url
                            || !a.enabled
                            || a.status != AccountStatus::Ready
                    })
                    .map(|a| a.id.clone())
                    .collect(),
                ..Default::default()
            };
            loop {
                let decision = rotation::registered_on_provider(registry, &accounts, &req)
                    .map_err(|_| CHOOSE)?;
                if decision["action"] == "stop" {
                    reason.get_or_insert(Error {
                        status: Some(429),
                        message: "No image quota is available right now.",
                    });
                    break;
                }
                let id = decision["accountId"].as_str().unwrap_or(&req.account_id);
                let Some(account) = accounts
                    .iter()
                    .find(|a| a.id == id && !req.exclude_account_ids.contains(&a.id))
                else {
                    break;
                };
                let (model, provider) = req.selected_model(&decision).ok_or(CHOOSE)?;
                if (!siblings && req.model.as_deref() != Some(model))
                    || (account.backend == BackendId::Omp && provider != req.provider.as_deref())
                {
                    break;
                }
                match attempt(registry, account, model, provider, &args, &files.references).await {
                    Ok(bytes) => {
                        let directory = cwd.to_owned();
                        let model = model.to_owned();
                        let provider = provider
                            .unwrap_or(account.backend.canonical_name())
                            .to_owned();
                        let account = account.clone();
                        return tokio::task::spawn_blocking(move || {
                            files.save(&directory, bytes, &account, &model, &provider)
                        })
                        .await
                        .map_err(|_| "Could not save the image.")?;
                    }
                    Err(error) => {
                        if error.status == Some(429) {
                            req.account_id.clone_from(&account.id);
                            req.error = Some(
                                json!({"code":"rate_limit_exceeded","message":"Image generation limit"}),
                            );
                            req.phase = Some(rotation::RotationPhase::Error);
                            req.exclude_account_ids.push(account.id.clone());
                            reason = Some(error);
                            continue;
                        }
                        // Never repeat an ambiguous network failure or a rejected prompt.
                        let next = matches!(error.status, Some(401 | 403 | 404 | 503))
                            || [AUTH, UNSUPPORTED].contains(&error.message);
                        unavailable |= error.status == Some(503);
                        if !next {
                            return Err(explain(&error));
                        }
                        reason = Some(error);
                        break;
                    }
                }
            }
        }
        if !unavailable || spare.is_empty() {
            break;
        }
        candidates = std::mem::take(&mut spare);
    }
    Err(reason.map_or_else(|| CHOOSE.to_owned(), |error| explain(&error)))
}

#[cfg(test)]
mod tests;
