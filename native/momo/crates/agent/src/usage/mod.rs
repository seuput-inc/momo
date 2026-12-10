//! Account usage (unit `usage`): the one owner of what the status bar strip, the usage popover and Insights › Usage
//! show of each registered account's rate-limit windows, plan, resets and read failures, and of their history.
//!
//! Feeders, each attributing a reading to the registered account it came through (Account-First, #58: nothing here
//! looks for a CLI or a key the person did not register):
//! - stock omp's usage readers, read by a tab of an OMP account (main's `get_usage` → `usage.ingestStock`);
//! - Claude Code's `rate_limit_event` lines while a turn of a Claude Code account runs ([`observe_claude_line`]);
//! - Codex app-server's rate-limit snapshots while a Codex account's session runs ([`observe_codex_rate_limits`]);
//! - the core's own reads of every Claude Code, Codex and Antigravity account with that account's sign-in
//!   (`usage:refresh`, [`active`]), which need no tab and no turn.
//!
//! Readers: `usage:overview`, `usage:history` and `usage:refresh` (`ipc.rs`).

pub mod active;
pub mod book;
pub mod distribution;
pub mod ipc;
pub mod model;
pub mod normalize;
pub mod rotation;
#[cfg(test)]
mod tests;

use std::sync::Arc;

use serde_json::Value;

pub use book::{UsageBook, book_for_dir};
pub use ipc::register;
pub use model::{
    PlanTier, Reading, SortKey, SortOrder, UsageEntry, UsageHistory, UsageOverview, UsagePlan,
    UsageSample, UsageSort, UsageSource, UsageState, UsageWindow, WindowKind, WindowStatus,
};

/// The book of the profile the core was started for.
pub fn shared_book() -> Arc<UsageBook> {
    book_for_dir(crate::accounts::shared_registry().user_data())
}

/// Self-heals an account's sign-in status (`NeedsAuth` → `Ready`) and clears any stale
/// `auth_expired` / `renews_on_run` failure in the usage book when a live CLI turn completes
/// successfully on that account.
pub fn note_account_turn_succeeded(account_id: Option<&str>) {
    let Some(account_id) = account_id else {
        return;
    };
    let registry = crate::accounts::shared_registry();
    registry.record_sign_in(account_id, true);
    book_for_dir(registry.user_data()).clear_auth_failure(account_id);
    active::clear_account_pace(registry.user_data(), account_id);
}

/// A Claude Code stdout line of a session of `account_id`: a `rate_limit_event` updates that account's window. Any
/// other line, or a session without a registered account, is left alone.
pub fn observe_claude_line(account_id: Option<&str>, line: &str) {
    let Some(account) = account_id else { return };
    if !line.contains("rate_limit_event") {
        return;
    }
    let Ok(value) = serde_json::from_str::<Value>(line.trim()) else {
        return;
    };
    if let Some(window) = normalize::claude_rate_limit_window(&value) {
        let reg = crate::accounts::shared_registry();
        reg.record_sign_in(account, true);
        active::clear_account_pace(reg.user_data(), account);
        book_for_dir(reg.user_data()).record_window(
            account,
            "claude_code",
            UsageSource::ClaudeStream,
            window,
            crate::clock::now_ms(),
        );
    }
}

/// A Codex app-server `account/rateLimits/updated` notification of a session of `account_id`.
pub fn observe_codex_rate_limits(
    account_id: Option<&str>,
    home: Option<&str>,
    params: Option<&Value>,
) {
    let (Some(account), Some(params)) = (account_id, params) else {
        return;
    };
    let now = crate::clock::now_ms();
    if let Some(reading) = normalize::codex_reading(params, now) {
        let reg = crate::accounts::shared_registry();
        reg.record_sign_in(account, true);
        active::clear_account_pace(reg.user_data(), account);
        if let Some(plan_tier) = reading.plan.as_ref().and_then(normalize::account_tier) {
            reg.merge_identity(
                account,
                crate::agent::types::ProviderCliKind::Codex,
                crate::accounts::AccountIdentity {
                    plan_tier: Some(plan_tier),
                    ..Default::default()
                },
                |_, dir| home.map(std::path::Path::new) == Some(dir),
            );
        }
        book_for_dir(reg.user_data()).record_reading(account, reading, now);
    }
}
