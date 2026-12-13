//! `usage:overview`, `usage:history` and `usage:refresh`, the page's reads (served by the core, `ipc/mod.rs` `OWNED`),
//! main's `usage.ingestStock` / `usage.recordFailure`, through which a tab's stock usage read reaches the book, and
//! `usage.reports`, the book read back as `get_usage` reports for a computer where no omp tab can read them.

use std::path::Path;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::book::{UsageBook, book_for_dir};
use super::model::{UsageOverview, UsageSort, UsageState, WindowStatus};
use super::normalize::stock_readings;
use crate::accounts::{AccountRegistry, AccountRuntimeKind, RegisteredAccount};
use crate::ipc::{Handled, IpcContext};
use crate::server::{Answer, Call, Fault, Registry, Reply};

/// What `usage:history` reads without a `sinceMs`: the last week.
const DEFAULT_HISTORY_MS: u64 = 7 * 24 * 60 * 60 * 1000;

fn registry(user_data: Option<&Path>) -> Arc<AccountRegistry> {
    user_data.map_or_else(
        crate::accounts::shared_registry,
        crate::accounts::registry_for_dir,
    )
}

fn book(user_data: Option<&Path>) -> Arc<UsageBook> {
    user_data.map_or_else(super::shared_book, book_for_dir)
}

fn accounts(registry: &AccountRegistry) -> Result<Vec<RegisteredAccount>, Fault> {
    registry
        .list()
        .map(|list| list.accounts)
        .map_err(|err| Fault::new("corrupt_accounts_store", err))
}

fn first_arg<T: for<'de> Deserialize<'de> + Default>(args: &[Value]) -> Result<T, Fault> {
    match args.first() {
        None | Some(Value::Null) => Ok(T::default()),
        Some(value) => serde_json::from_value(value.clone())
            .map_err(|err| Fault::new("invalid_params", err.to_string())),
    }
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OverviewArgs {
    #[serde(default)]
    sort: UsageSort,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HistoryArgs {
    #[serde(default)]
    key: Option<String>,
    #[serde(default)]
    since_ms: Option<u64>,
}

fn to_ipc_value(value: impl Serialize) -> Result<Option<Value>, Fault> {
    serde_json::to_value(value)
        .map(Some)
        .map_err(|err| Fault::new("internal", err.to_string()))
}

/// The overview of every enabled registered account in the asked order.
pub fn ipc_usage_overview(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let opts: OverviewArgs = first_arg(&args)?;
        let user_data = ctx.user_data.as_deref();
        let accounts = accounts(&registry(user_data))?;
        let overview = book(user_data).overview(&accounts, opts.sort, crate::clock::now_ms());
        to_ipc_value(overview)
    })
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RefreshArgs {
    #[serde(default)]
    sort: UsageSort,
    #[serde(flatten)]
    options: super::active::RefreshOptions,
}

/// Reads every registered OMP, Claude Code, Codex and Antigravity account's usage with its own sign-in (no tab needed;
/// `force` for the person's refresh, else only accounts not read in the last minutes), then answers the overview.
pub fn ipc_usage_refresh(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let opts: RefreshArgs = first_arg(&args)?;
        let user_data = ctx.user_data.as_deref();
        let registry = registry(user_data);
        let book = book(user_data);
        super::active::refresh(&registry, &book, &opts.options).await;
        let accounts = accounts(&registry)?;
        let overview = book.overview(&accounts, opts.sort, crate::clock::now_ms());
        to_ipc_value(overview)
    })
}

/// The window shares the book kept, of one entry or all, of enabled registered accounts only.
pub fn ipc_usage_history(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let opts: HistoryArgs = first_arg(&args)?;
        let since = opts
            .since_ms
            .unwrap_or_else(|| crate::clock::now_ms().saturating_sub(DEFAULT_HISTORY_MS));
        let user_data = ctx.user_data.as_deref();
        let accounts = accounts(&registry(user_data))?;
        let history = book(user_data).history(&accounts, opts.key.as_deref(), since);
        to_ipc_value(history)
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct IngestStockParams {
    account_id: String,
    #[serde(default)]
    reports: Vec<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FailureParams {
    account_id: String,
    message: String,
    #[serde(default)]
    auth: bool,
}

/// Refresh profile ownership first: a tab can sign in or out before the next catalog read.
fn omp_account(registry: &AccountRegistry, id: &str) -> Option<RegisteredAccount> {
    registry.list().ok()?.accounts.into_iter().find(|account| {
        account.id == id && account.enabled && account.kind == AccountRuntimeKind::Omp
    })
}

/// Stock's reports of a tab of `accountId`: taken only for a registered, enabled OMP account.
pub fn ingest_stock(registry: &AccountRegistry, book: &UsageBook, params: &Value) -> bool {
    let Ok(params) = serde_json::from_value::<IngestStockParams>(params.clone()) else {
        return false;
    };
    ingest_reports(registry, book, &params.account_id, &params.reports)
}

/// The live desktop bridge already has the account binding and the decoded reports.
pub fn ingest_reports(
    registry: &AccountRegistry,
    book: &UsageBook,
    account_id: &str,
    reports: &[Value],
) -> bool {
    let Some(account) = omp_account(registry, account_id) else {
        return false;
    };
    let readings = stock_readings(reports);
    if book.ingest_profile(&account, readings, crate::clock::now_ms()) {
        registry.record_sign_in(account_id, true);
    }
    true
}

fn rpc_ingest_stock(call: Call) -> Answer {
    let params = call.params::<Value>();
    Box::pin(async move {
        let params = params?;
        let registry = crate::accounts::shared_registry();
        let ingested = ingest_stock(&registry, &super::shared_book(), &params);
        Reply::json(&serde_json::json!({ "ingested": ingested }))
    })
}

fn rpc_record_failure(call: Call) -> Answer {
    let params = call.params::<FailureParams>();
    Box::pin(async move {
        let params = params?;
        let registry = crate::accounts::shared_registry();
        let known = registry
            .get_account(&params.account_id)
            .is_some_and(|account| account.enabled);
        if known {
            super::shared_book().record_failure(
                &params.account_id,
                &params.message,
                params.auth,
                crate::clock::now_ms(),
            );
        }
        Reply::json(&serde_json::json!({ "recorded": known }))
    })
}

/// The book's figures as `get_usage` answers them (the bridge's `WireUsageReport`): one report per measured entry,
/// what `usage.read` and the usage pages read on a computer whose tabs run other backends and no omp. An entry with no
/// figures yet is no report, as stock lists none for an account it could not read.
pub fn ledger_reports(overview: &UsageOverview) -> Value {
    let reports: Vec<Value> = overview
        .entries
        .iter()
        .filter(|entry| {
            !entry.windows.is_empty()
                && matches!(
                    entry.state,
                    UsageState::Ok | UsageState::RefreshFailed { .. }
                )
        })
        .map(|entry| {
            let limits: Vec<Value> = entry
                .windows
                .iter()
                .map(|window| {
                    let mut limit = serde_json::json!({
                        "id": format!("{}:{}", entry.provider, window.id),
                        "label": if window.label.is_empty() { window.id.as_str() } else { window.label.as_str() },
                        "windowId": window.id,
                        "status": match window.status {
                            WindowStatus::Ok => "ok",
                            WindowStatus::Warning => "warning",
                            WindowStatus::Exhausted => "exhausted",
                        },
                    });
                    if let Some(used) = window.used {
                        limit["usedFraction"] = serde_json::json!(used);
                    }
                    if let Some(at) = window.resets_at_ms {
                        limit["resetsAt"] = serde_json::json!(at);
                    }
                    limit
                })
                .collect();
            let mut report = serde_json::json!({
                "provider": entry.provider,
                "account": entry.credential.clone().unwrap_or_else(|| entry.account_label.clone()),
                "accountId": entry.account_id,
                "limits": limits,
            });
            if let Some(at) = entry.fetched_at_ms {
                report["fetchedAt"] = serde_json::json!(at);
            }
            if let Some(plan) = &entry.plan {
                report["plan"] = serde_json::json!(plan.label);
            }
            if let Some(credits) = &entry.credits {
                report["credits"] = credits.clone();
            }
            if entry.active {
                report["active"] = Value::Bool(true);
            }
            report
        })
        .collect();
    serde_json::json!({ "reports": reports, "source": "ledger" })
}

fn rpc_reports(_call: Call) -> Answer {
    Box::pin(async move {
        let accounts = accounts(&crate::accounts::shared_registry())?;
        let overview =
            super::shared_book().overview(&accounts, UsageSort::default(), crate::clock::now_ms());
        Reply::json(&ledger_reports(&overview))
    })
}

fn rpc_overview(_call: Call) -> Answer {
    Box::pin(async move {
        let accounts = accounts(&crate::accounts::shared_registry())?;
        let overview =
            super::shared_book().overview(&accounts, UsageSort::default(), crate::clock::now_ms());
        Reply::json(&overview)
    })
}

/// Registers main's feeders (`usage.ingestStock`, `usage.recordFailure`) and the ledger read (`usage.reports`).
pub fn register(registry: &mut Registry) {
    registry.add("usage.reports", rpc_reports);
    registry.add("usage.overview", rpc_overview);
    registry.add("usage.rotation", super::rotation::rpc);
    registry.add("usage.ingestStock", rpc_ingest_stock);
    registry.add("usage.recordFailure", rpc_record_failure);
}
