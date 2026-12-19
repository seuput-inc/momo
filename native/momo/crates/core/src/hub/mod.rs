//! The hub (batch H2: `docs/rust-remaining-units.md` §2.4, 9d–9f): the one thread that runs the subsystems whose rules
//! main calls synchronously. Its frame (thread, connections, `Kind`, `Out`, the order of what goes to main) is
//! `momo_base::hub`; this module names the kinds it runs (`kinds`, installed by `install`), keeps the hub's test probe
//! and desktop slot, and listens where main says (`listen`).

use tokio::io::{AsyncRead, AsyncWrite};

pub use momo_base::hub::*;

pub(crate) mod bridge_health;
pub(crate) mod desktop;
pub(crate) use desktop::call_desktop;
pub(crate) mod desktop_slot;
pub(crate) mod listen;
#[cfg(test)]
mod probe;
mod session_list;
mod session_rows;
mod session_summaries;
pub(crate) use session_summaries::Roster as DesktopRoster;
#[cfg(test)]
mod tests;
mod worktree_removals;

pub use listen::listen_from_env;

/// Every kind the hub runs.
pub fn kinds() -> &'static [Kind] {
    &[
        #[cfg(test)]
        probe::KIND,
        crate::agentctl::bot_folder::KIND,
        crate::agentctl::target_answer::KIND,
        crate::control::LAUNCH,
        momo_base::control::HOST_COMMANDS,
        momo_base::disk::deferred::KIND,
        momo_base::disk::SCRATCH_OWNERS,
        momo_base::launch::KIND,
        momo_base::snowflake::KIND,
        bridge_health::KIND,
        desktop_slot::KIND,
        session_list::KIND,
        session_summaries::KIND,
        worktree_removals::KIND,
        crate::browsing::relay::KIND,
        crate::visuals::KIND,
        crate::pool::KIND,
        crate::pool::layout::KIND,
        crate::pool::rules::KIND,
        crate::prefs::KIND,
        crate::resume::RESUME_KIND,
        crate::resume::CONNECTIVITY_KIND,
        crate::app_update::KIND,
        crate::tools::KIND,
        crate::sessions::deleted::KIND,
        crate::sessions::kinds::KIND,
        crate::web::store::BLOCKS_KIND,
        crate::remote::quota::KIND,
        crate::remote::host_runs::KIND,
        crate::usage::distribution::KIND,
    ]
}

/// Installs [`kinds`] in the hub's frame, and what the crates below ask of this one (once): `server::registry` and
/// every connection do.
pub fn install() {
    set_kinds(kinds);
    crate::sessions::ipc::install_publications(|key, write| match key {
        "summaries" => Ok(session_summaries::current(write)),
        _ => session_list::publication(key, write),
    });
    crate::lower_hooks::install();
    crate::web::layouts::install(|file, change| {
        crate::prefs::update(file, "webTabLayouts", change)
    });
}

/// Install profile-wide owners before the pool restores any tabs. These instances
/// live on the hub's one thread for the lifetime of the shell-owned process.
pub(crate) fn open_desktop(
    profile: &std::path::Path,
    owner: Local,
    tools: &serde_json::Value,
) -> Result<(), crate::server::Fault> {
    use serde_json::json;
    open_local(
        &crate::sessions::deleted::KIND,
        1,
        &json!({"current":profile.join("deleted-sessions.json")}),
        owner,
    )?;
    open_local(&bridge_health::KIND, 2, &json!({"desktop":true}), owner)?;
    open_local(
        &crate::pool::layout::KIND,
        desktop::WEB_LAYOUT,
        &json!({}),
        owner,
    )?;
    // Every write of a setting, whoever made it: the open sessions follow it (`pool::session_prefs`).
    open_local(&crate::prefs::KIND, 9, &json!({}), owner)?;
    crate::tools::open_desktop(tools)?;
    crate::app_update::open_desktop(tools)?;
    desktop::open_disk(profile, tools)?;
    Ok(())
}

/// Serves one connection of main's ([`momo_base::hub::serve_conn`]) with this crate's kinds installed.
pub async fn serve_conn<R, W>(reader: R, writer: W, token: Option<String>)
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    install();
    momo_base::hub::serve_conn(reader, writer, token).await;
}
