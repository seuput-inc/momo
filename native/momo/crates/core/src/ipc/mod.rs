//! The command entry (unit 9a, H(c)): the channels of the page's `invoke`/`send` the core serves itself. The Tauri
//! shell (`crates/tauri-shell/src/core_ipc.rs`) hands `IPC_POLICY` and `<userData>` once per core (`ipc.start`) and
//! sends every call of a channel listed in `channels.json` here over its `client: "shell"` connection (`ipc.call`):
//! desktop page calls directly from `omp_ipc`, and main's own callers (paired pages, agents) through the shell's
//! `ipc.call`, keeping one writer per lane.
//!
//! The table names channels and their handlers, nothing else: a channel's direction and web permission are
//! `IPC_POLICY`'s (`src/main/web/ipc-policy.ts`, typed over the channel union), which the shell hands over as data in
//! `ipc.start`. A channel served here that the policy does not list as `invoke` or `send` refuses the start.
//!
//! Order: a page's calls reach a handler in the order the page made them, as Electron runs them. Each caller (a
//! window's page, a paired page's connection) has a lane that takes its calls in the order their lines came (the
//! server calls `ipc.call`'s handler before it reads the next line). A `send` runs to its end before the lane takes
//! the next call; an `invoke` is started (its handler called) in turn and then answers on its own, as an async
//! Electron handler does.
//!
//! The web permission check of a paired page's call stays in main's `ws-router.ts` until the web router moves (8c).

pub use momo_base::ipc::{BinOutcome, Caller, Handled, HandledBin, IpcContext, port};
use momo_base::relock::Relock;
mod aimemory_os;
mod bot_connectors;
mod rpc;
mod runtime;
mod shell;
mod sidecar;
pub(crate) mod tabs;
mod terminal;
mod updater;
mod windows;
pub(crate) use windows::shell_request;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex, MutexGuard};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};

use crate::server::{Answer, Call, Fault, Registry, Reply};

/// Main's callerFromCorePort resolves live windows for the remaining port-backed calls. The shell supplies a desktop
/// page's id; WebWindows registers its negative id with the router for the lifetime of a paired device's window.
fn local_read_window(ctx: &IpcContext) -> Option<i64> {
    let caller = &ctx.caller;
    let win = caller.window?;
    let page = if win > 0 {
        caller.conn_id.is_none()
            && caller.device_id.is_none()
            && caller.native_window != Some(false)
    } else {
        win < 0
            && caller.conn_id.as_deref().is_some_and(|id| !id.is_empty())
            && caller.device_id.as_deref().is_some_and(|id| !id.is_empty())
            && crate::web::router::names(win)
    };
    page.then_some(win)
}

pub fn register(registry: &mut Registry) {
    registry.add("win.create", windows::create);
    rpc::register(registry);
    runtime::register(registry);
    shell::register(registry);
    sidecar::register(registry);
    tabs::register(registry);
    terminal::register(registry);
    // Taken in the read loop, as `ipc.call` is: a call whose line follows the start's finds the table.
    registry.add("ipc.start", |call| {
        let started = start(&call);
        Box::pin(async move { started })
    });
    registry.add("ipc.call", enqueue);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Dir {
    Invoke,
    Send,
}

type JsonHandler = fn(IpcContext, Vec<Value>) -> Handled;
type BinHandler = fn(IpcContext, Vec<Value>, Option<Vec<u8>>) -> HandledBin;

#[derive(Clone, Copy)]
enum ChannelHandler {
    Json(JsonHandler),
    Bin(BinHandler),
}

struct Owned {
    channel: &'static str,
    handler: JsonHandler,
}

struct OwnedBin {
    channel: &'static str,
    handler: BinHandler,
}

/// The channels the core serves. Must match `channels.json` 1-to-1 (pinned by `channels_json_matches_owned`).
const OWNED: &[Owned] = &[
    Owned {
        channel: "account-rotation:get",
        handler: crate::models::ipc::ipc_account_rotation_get,
    },
    Owned {
        channel: "account-rotation:set",
        handler: crate::models::ipc::ipc_account_rotation_set,
    },
    Owned {
        channel: "accounts:add-api",
        handler: crate::accounts::ipc::ipc_accounts_add_api,
    },
    Owned {
        channel: "accounts:add-cli-cancel",
        handler: crate::accounts::ipc::ipc_accounts_add_cli_cancel,
    },
    Owned {
        channel: "accounts:add-cli-start",
        handler: crate::accounts::ipc::ipc_accounts_add_cli_start,
    },
    Owned {
        channel: "accounts:add-omp",
        handler: crate::accounts::ipc::ipc_accounts_add_omp,
    },
    Owned {
        channel: "accounts:cli-login-status",
        handler: crate::accounts::ipc::ipc_accounts_cli_login_status,
    },
    Owned {
        channel: "accounts:list",
        handler: crate::accounts::ipc::ipc_accounts_list,
    },
    Owned {
        channel: "accounts:probe-host",
        handler: crate::accounts::ipc::ipc_accounts_probe_host,
    },
    Owned {
        channel: "accounts:remove",
        handler: crate::accounts::ipc::ipc_accounts_remove,
    },
    Owned {
        channel: "accounts:update",
        handler: crate::accounts::ipc::ipc_accounts_update,
    },
    Owned {
        channel: "accounts:verify",
        handler: crate::accounts::ipc::ipc_accounts_verify,
    },
    Owned {
        channel: "agent:detect-backends",
        handler: crate::agent::ipc::ipc_detect_backends,
    },
    Owned {
        channel: "agent:health-check",
        handler: crate::agent::ipc::ipc_health_check,
    },
    Owned {
        channel: "agent:list-backends",
        handler: crate::agent::ipc::ipc_list_backends,
    },
    Owned {
        channel: "agent:resolve-backend",
        handler: crate::agent::ipc::ipc_resolve_backend,
    },
    Owned {
        channel: "ai-memory:cancel-handoff",
        handler: crate::aimemory::ipc::ipc_cancel_handoff,
    },
    Owned {
        channel: "ai-memory:care",
        handler: crate::aimemory::ipc::ipc_care,
    },
    Owned {
        channel: "ai-memory:care-undo",
        handler: crate::aimemory::ipc::ipc_care_undo,
    },
    Owned {
        channel: "ai-memory:copy-web-password",
        handler: aimemory_os::ipc_copy_web_password,
    },
    Owned {
        channel: "ai-memory:delete-page",
        handler: crate::aimemory::ipc::ipc_delete_page,
    },
    Owned {
        channel: "ai-memory:feedback",
        handler: crate::aimemory::ipc::ipc_feedback,
    },
    Owned {
        channel: "ai-memory:get-state",
        handler: crate::aimemory::ipc::ipc_get_state,
    },
    Owned {
        channel: "ai-memory:handoffs",
        handler: crate::aimemory::ipc::ipc_handoffs,
    },
    Owned {
        channel: "ai-memory:lint",
        handler: crate::aimemory::ipc::ipc_lint,
    },
    Owned {
        channel: "ai-memory:observations",
        handler: crate::aimemory::ipc::ipc_observations,
    },
    Owned {
        channel: "ai-memory:open-web",
        handler: aimemory_os::ipc_open_web,
    },
    Owned {
        channel: "ai-memory:overview",
        handler: crate::aimemory::ipc::ipc_overview,
    },
    Owned {
        channel: "ai-memory:pages",
        handler: crate::aimemory::ipc::ipc_pages,
    },
    Owned {
        channel: "ai-memory:profile",
        handler: crate::aimemory::ipc::ipc_profile,
    },
    Owned {
        channel: "ai-memory:projects",
        handler: crate::aimemory::ipc::ipc_projects,
    },
    Owned {
        channel: "ai-memory:purge",
        handler: crate::aimemory::ipc::ipc_purge,
    },
    Owned {
        channel: "ai-memory:read-page",
        handler: crate::aimemory::ipc::ipc_read_page,
    },
    Owned {
        channel: "ai-memory:recent",
        handler: crate::aimemory::ipc::ipc_recent,
    },
    Owned {
        channel: "ai-memory:restore-page",
        handler: crate::aimemory::ipc::ipc_restore_page,
    },
    Owned {
        channel: "ai-memory:retry",
        handler: crate::aimemory::ipc::ipc_retry,
    },
    Owned {
        channel: "ai-memory:reveal-data",
        handler: aimemory_os::ipc_reveal_data,
    },
    Owned {
        channel: "ai-memory:search",
        handler: crate::aimemory::ipc::ipc_search,
    },
    Owned {
        channel: "ai-memory:sessions",
        handler: crate::aimemory::ipc::ipc_sessions,
    },
    Owned {
        channel: "ai-memory:set-terminal",
        handler: crate::aimemory::ipc::ipc_set_terminal,
    },
    Owned {
        channel: "ai-memory:sweep",
        handler: crate::aimemory::ipc::ipc_sweep,
    },
    Owned {
        channel: "ai-memory:write-page",
        handler: crate::aimemory::ipc::ipc_write_page,
    },
    Owned {
        channel: "app:quit",
        handler: crate::procs::ipc::ipc_app_quit,
    },
    Owned {
        channel: "app:remove-from-computer",
        handler: crate::procs::ipc::ipc_app_remove,
    },
    Owned {
        channel: "bench:abort",
        handler: crate::stats::ipc::ipc_bench_abort,
    },
    Owned {
        channel: "bench:run",
        handler: crate::stats::ipc::ipc_bench_run,
    },
    Owned {
        channel: "board:open-window",
        handler: crate::sessions::ipc::ipc_board_open_window,
    },
    Owned {
        channel: "bot-connectors:command",
        handler: bot_connectors::ipc_command,
    },
    Owned {
        channel: "bots:command",
        handler: crate::routines::ipc::ipc_bots_command,
    },
    Owned {
        channel: "bots:itemsChange",
        handler: crate::routines::ipc::ipc_bots_items_change,
    },
    Owned {
        channel: "bots:itemsV2",
        handler: crate::routines::ipc::ipc_bots_items_v2,
    },
    Owned {
        channel: "bridge-health:get",
        handler: crate::omp::ipc::ipc_bridge_health_get,
    },
    Owned {
        channel: "bridge-health:take",
        handler: crate::omp::ipc::ipc_bridge_health_take,
    },
    Owned {
        channel: "cli-update:get-state",
        handler: crate::tools::ipc::ipc_cli_update_get_state,
    },
    Owned {
        channel: "cli-update:now",
        handler: crate::tools::ipc::ipc_cli_update_now,
    },
    Owned {
        channel: "cli-tools:check",
        handler: crate::agent::cli_manager::ipc::ipc_check,
    },
    Owned {
        channel: "cli-tools:get-state",
        handler: crate::agent::cli_manager::ipc::ipc_get_state,
    },
    Owned {
        channel: "cli-tools:install",
        handler: crate::agent::cli_manager::ipc::ipc_install,
    },
    Owned {
        channel: "cli-tools:update",
        handler: crate::agent::cli_manager::ipc::ipc_update,
    },
    Owned {
        channel: "connectivity:report",
        handler: crate::resume::ipc_connectivity_report,
    },
    Owned {
        channel: "control-socket:failure",
        handler: crate::control::ipc_start_failure,
    },
    Owned {
        channel: "credit-spend:get",
        handler: crate::models::ipc::ipc_credit_spend_get,
    },
    Owned {
        channel: "credit-spend:set",
        handler: crate::models::ipc::ipc_credit_spend_set,
    },
    Owned {
        channel: "diagnostics:build",
        handler: crate::diagnostic_bundle::ipc_diagnostics_build,
    },
    Owned {
        channel: "disk-care:get-state",
        handler: crate::disk::ipc_get_state,
    },
    Owned {
        channel: "disk-care:run",
        handler: crate::disk::ipc_run,
    },
    Owned {
        channel: "draft-pictures:put",
        handler: crate::draft_pictures::ipc_put,
    },
    Owned {
        channel: "draft-pictures:read",
        handler: crate::draft_pictures::ipc_read,
    },
    Owned {
        channel: "draft-pictures:remove",
        handler: crate::draft_pictures::ipc_remove,
    },
    Owned {
        channel: "extension-ui:open",
        handler: rpc::ipc_extension_ui_open,
    },
    Owned {
        channel: "extension-ui:respond",
        handler: rpc::ipc_extension_ui_respond,
    },
    Owned {
        channel: "extension-ui:state",
        handler: rpc::ipc_extension_ui_state,
    },
    Owned {
        channel: "extension-ui:submit-work-question",
        handler: rpc::ipc_work_question_submit,
    },
    Owned {
        channel: "extension-update:get-state",
        handler: crate::tools::ipc::ipc_extension_update_get_state,
    },
    Owned {
        channel: "extension-update:now",
        handler: crate::tools::ipc::ipc_extension_update_now,
    },
    Owned {
        channel: "fs:list",
        handler: crate::fs::ipc::ipc_list,
    },
    Owned {
        channel: "fs:media-release",
        handler: crate::fs::ipc::ipc_media_release,
    },
    Owned {
        channel: "fs:media-stream",
        handler: crate::fs::ipc::ipc_media_stream,
    },
    Owned {
        channel: "fs:mutate",
        handler: crate::fs::ipc::ipc_mutate,
    },
    Owned {
        channel: "fs:format",
        handler: crate::fs::ipc::ipc_format,
    },
    Owned {
        channel: "fs:read",
        handler: crate::fs::ipc::ipc_read,
    },
    Owned {
        channel: "fs:read-image",
        handler: crate::fs::ipc::ipc_read_image,
    },
    Owned {
        channel: "fs:reveal-copy",
        handler: crate::fs::ipc::ipc_reveal_copy,
    },
    Owned {
        channel: "fs:search",
        handler: crate::fs::ipc::ipc_search,
    },
    Owned {
        channel: "fs:stat",
        handler: crate::fs::ipc::ipc_stat,
    },
    Owned {
        channel: "github-auth:fill-identity",
        handler: crate::gh::auth::ipc_fill_identity,
    },
    Owned {
        channel: "github-auth:login-cancel",
        handler: crate::gh::auth::ipc_login_cancel,
    },
    Owned {
        channel: "github-auth:login-open",
        handler: crate::gh::auth::ipc_login_open,
    },
    Owned {
        channel: "github-auth:login-start",
        handler: crate::gh::auth::ipc_login_start,
    },
    Owned {
        channel: "github-auth:logout",
        handler: crate::gh::auth::ipc_logout,
    },
    Owned {
        channel: "github-auth:product-star",
        handler: crate::gh::auth::ipc_product_star,
    },
    Owned {
        channel: "github-auth:refresh",
        handler: crate::gh::auth::ipc_refresh,
    },
    Owned {
        channel: "github-auth:switch",
        handler: crate::gh::auth::ipc_switch,
    },
    Owned {
        channel: "host-desktop:get",
        handler: crate::omp::ipc::ipc_host_desktop_get,
    },
    Owned {
        channel: "host-desktop:update",
        handler: crate::omp::ipc::ipc_host_desktop_update,
    },
    Owned {
        channel: "host-omp-update:get",
        handler: crate::omp::ipc::ipc_host_omp_update_get,
    },
    Owned {
        channel: "host-omp-update:now",
        handler: crate::omp::ipc::ipc_host_omp_update_now,
    },
    Owned {
        channel: "image:to-model",
        handler: crate::fs::ipc::ipc_image_to_model,
    },
    Owned {
        channel: "local-engines:get",
        handler: crate::models::ipc::ipc_local_engines_get,
    },
    Owned {
        channel: "local-engines:set",
        handler: crate::models::ipc::ipc_local_engines_set,
    },
    Owned {
        channel: "log:snapshot",
        handler: crate::logs::ipc_snapshot,
    },
    Owned {
        channel: "mail-accounts:command",
        handler: crate::routines::ipc::ipc_mail_accounts_command,
    },
    Owned {
        channel: "mobile-web:blocks-list",
        handler: crate::web::ipc::ipc_blocks_list,
    },
    Owned {
        channel: "mobile-web:blocks-remove",
        handler: crate::web::ipc::ipc_blocks_remove,
    },
    Owned {
        channel: "mobile-web:command",
        handler: crate::web::ipc::ipc_mobile_command,
    },
    Owned {
        channel: "mobile-web:devices-list",
        handler: crate::web::ipc::ipc_devices_list,
    },
    Owned {
        channel: "mobile-web:devices-rename",
        handler: crate::web::ipc::ipc_devices_rename,
    },
    Owned {
        channel: "mobile-web:devices-revoke",
        handler: crate::web::ipc::ipc_devices_revoke,
    },
    Owned {
        channel: "mobile-web:devices-set-grants",
        handler: crate::web::ipc::ipc_devices_set_grants,
    },
    Owned {
        channel: "mobile-web:devices-set-limits",
        handler: crate::web::ipc::ipc_devices_set_limits,
    },
    Owned {
        channel: "mobile-web:get-state",
        handler: crate::web::ipc::ipc_mobile_get_state,
    },
    Owned {
        channel: "mobile-web:pairing-respond",
        handler: crate::web::ipc::ipc_pairing_respond,
    },
    Owned {
        channel: "model-setup:abort",
        handler: crate::stats::ipc::ipc_model_setup_abort,
    },
    Owned {
        channel: "model-setup:pick-get",
        handler: crate::stats::ipc::ipc_model_setup_pick_get,
    },
    Owned {
        channel: "model-setup:pick-set",
        handler: crate::stats::ipc::ipc_model_setup_pick_set,
    },
    Owned {
        channel: "model-setup:run",
        handler: crate::stats::ipc::ipc_model_setup_run,
    },
    Owned {
        channel: "model-setup:status",
        handler: crate::stats::ipc::ipc_model_setup_status,
    },
    Owned {
        channel: "models:override-set",
        handler: crate::models::ipc::ipc_override_set,
    },
    Owned {
        channel: "models:provider-delete",
        handler: crate::models::ipc::ipc_provider_delete,
    },
    Owned {
        channel: "models:provider-upsert",
        handler: crate::models::ipc::ipc_provider_upsert,
    },
    Owned {
        channel: "models:providers-list",
        handler: crate::models::ipc::ipc_providers_list,
    },
    Owned {
        channel: "models:signed-in",
        handler: crate::models::ipc::ipc_signed_in,
    },
    Owned {
        channel: "notebook:request",
        handler: crate::fs::ipc::ipc_notebook,
    },
    Owned {
        channel: "omp-update:get-state",
        handler: crate::tools::ipc::ipc_omp_update_get_state,
    },
    Owned {
        channel: "omp-update:now",
        handler: crate::tools::ipc::ipc_omp_update_now,
    },
    Owned {
        channel: "orchestration:get",
        handler: crate::accounts::ipc::ipc_orchestration_get,
    },
    Owned {
        channel: "orchestration:update",
        handler: crate::accounts::ipc::ipc_orchestration_update,
    },
    Owned {
        channel: "prefs:default-browser-install-relay",
        handler: crate::prefs::ipc::ipc_default_browser_install_relay,
    },
    Owned {
        channel: "prefs:default-browser-status",
        handler: crate::prefs::ipc::ipc_default_browser_status,
    },
    Owned {
        channel: "prefs:get",
        handler: crate::prefs::ipc::ipc_get,
    },
    Owned {
        channel: "prefs:get-launch-profile",
        handler: crate::prefs::ipc::ipc_get_launch_profile,
    },
    Owned {
        channel: "prefs:mac-permissions-request",
        handler: crate::prefs::ipc::ipc_mac_permissions_request,
    },
    Owned {
        channel: "prefs:mac-permissions-status",
        handler: crate::prefs::ipc::ipc_mac_permissions_status,
    },
    Owned {
        channel: "prefs:update-launch-profile",
        handler: crate::prefs::ipc::ipc_update_launch_profile,
    },
    Owned {
        channel: "prefs:update-sidebar",
        handler: crate::prefs::ipc::ipc_update_sidebar,
    },
    Owned {
        channel: "preview:command",
        handler: crate::browsing::ipc_command,
    },
    Owned {
        channel: "preview:device",
        handler: crate::emulator::ipc_device,
    },
    Owned {
        channel: "preview:history",
        handler: crate::browsing::ipc_history,
    },
    Owned {
        channel: "preview:host-port",
        handler: crate::browsing::ipc_host_port,
    },
    Owned {
        channel: "preview:open-file",
        handler: crate::browsing::ipc_open_file,
    },
    Owned {
        channel: "preview:page",
        handler: crate::browsing::ipc_page,
    },
    Owned {
        channel: "preview:profiles",
        handler: crate::browsing::ipc_profiles,
    },
    Owned {
        channel: "preview:save-pdf",
        handler: crate::browsing::ipc_save_pdf,
    },
    Owned {
        channel: "preview:stream-copy",
        handler: crate::browsing::ipc_stream_copy,
    },
    Owned {
        channel: "preview:stream-dialog",
        handler: crate::browsing::ipc_stream_dialog,
    },
    Owned {
        channel: "preview:stream-input",
        handler: crate::browsing::ipc_stream_input,
    },
    Owned {
        channel: "preview:stream-pdf",
        handler: crate::browsing::ipc_stream_pdf,
    },
    Owned {
        channel: "preview:stream-poll",
        handler: crate::browsing::ipc_stream_poll,
    },
    Owned {
        channel: "preview:visuals",
        handler: crate::visuals::ipc_visuals,
    },
    Owned {
        channel: "project-origin:get",
        handler: crate::git::project::ipc_project_origin_get,
    },
    Owned {
        channel: "remote:accounts",
        handler: crate::remote::ipc_accounts,
    },
    Owned {
        channel: "remote:block-peer",
        handler: crate::remote::ipc_block_peer,
    },
    Owned {
        channel: "remote:connect",
        handler: crate::remote::ipc_connect,
    },
    Owned {
        channel: "remote:dismiss-forgotten",
        handler: crate::remote::ipc_dismiss_forgotten,
    },
    Owned {
        channel: "remote:get-state",
        handler: crate::remote::ipc_get_state,
    },
    Owned {
        channel: "remote:list-dirs",
        handler: crate::remote::ipc_list_dirs,
    },
    Owned {
        channel: "remote:remove-host",
        handler: crate::remote::ipc_remove_host,
    },
    Owned {
        channel: "remote:rename-host",
        handler: crate::remote::ipc_rename_host,
    },
    Owned {
        channel: "remote:rename-peer",
        handler: crate::remote::ipc_rename_peer,
    },
    Owned {
        channel: "remote:revoke-peer",
        handler: crate::remote::ipc_revoke_peer,
    },
    Owned {
        channel: "remote:set-device-name",
        handler: crate::remote::ipc_set_device_name,
    },
    Owned {
        channel: "remote:set-device-section-order",
        handler: crate::remote::ipc_set_device_section_order,
    },
    Owned {
        channel: "remote:set-host-enabled",
        handler: crate::remote::ipc_set_host_enabled,
    },
    Owned {
        channel: "remote:set-peer-limits",
        handler: crate::remote::ipc_set_peer_limits,
    },
    Owned {
        channel: "remote:tailscale-action",
        handler: crate::remote::ipc_tailscale_action,
    },
    Owned {
        channel: "remote:watch-tailnet",
        handler: crate::remote::ipc_watch_tailnet,
    },
    Owned {
        channel: "resources:act",
        handler: crate::procs::ipc::ipc_resources_act,
    },
    Owned {
        channel: "resources:end-process",
        handler: crate::procs::ipc::ipc_resources_end_process,
    },
    Owned {
        channel: "resources:give-back",
        handler: crate::procs::ipc::ipc_resources_give_back,
    },
    Owned {
        channel: "resources:read",
        handler: crate::procs::ipc::ipc_resources_read,
    },
    Owned {
        channel: "resume:cancel-wait",
        handler: crate::resume::ipc_cancel_wait,
    },
    Owned {
        channel: "resume:continue",
        handler: crate::resume::ipc_continue,
    },
    Owned {
        channel: "resume:dismiss",
        handler: crate::resume::ipc_dismiss,
    },
    Owned {
        channel: "resume:stop",
        handler: crate::resume::ipc_stop,
    },
    Owned {
        channel: "rpc:command",
        handler: rpc::ipc_command,
    },
    Owned {
        channel: "rpc:command-for-tab",
        handler: rpc::ipc_command_for_tab,
    },
    Owned {
        channel: "runtime:startup-mark",
        handler: runtime::ipc_startup_mark,
    },
    Owned {
        channel: "schedules:command",
        handler: crate::routines::ipc::ipc_schedules_command,
    },
    Owned {
        channel: "schedules:log",
        handler: crate::routines::ipc::ipc_schedules_log,
    },
    Owned {
        channel: "session:open-new-window",
        handler: crate::sessions::ipc::ipc_session_open_new_window,
    },
    Owned {
        channel: "sessions:artwork",
        handler: crate::sessions::ipc::ipc_sessions_artwork,
    },
    Owned {
        channel: "sessions:delete",
        handler: crate::sessions::ipc::ipc_sessions_delete,
    },
    Owned {
        channel: "sessions:dump-bundle",
        handler: crate::diagnostic_bundle::ipc_sessions_dump_bundle,
    },
    Owned {
        channel: "sessions:hand-off",
        handler: crate::sessions::ipc::ipc_sessions_hand_off,
    },
    Owned {
        channel: "sessions:held",
        handler: tabs::ipc_sessions_held,
    },
    Owned {
        channel: "sessions:links",
        handler: crate::sessions::ipc::ipc_sessions_links,
    },
    Owned {
        channel: "sessions:list",
        handler: crate::sessions::ipc::ipc_sessions_list,
    },
    Owned {
        channel: "sessions:messages",
        handler: crate::sessions::ipc::ipc_sessions_messages,
    },
    Owned {
        channel: "sessions:move",
        handler: crate::sessions::ipc::ipc_sessions_move,
    },
    Owned {
        channel: "sessions:pull-request",
        handler: crate::sessions::ipc::ipc_sessions_pull_request,
    },
    Owned {
        channel: "sessions:remote-opened",
        handler: tabs::ipc_sessions_remote_opened,
    },
    Owned {
        channel: "sessions:rename",
        handler: crate::sessions::ipc::ipc_sessions_rename,
    },
    Owned {
        channel: "sessions:search",
        handler: crate::sessions::ipc::ipc_sessions_search,
    },
    Owned {
        channel: "sessions:stop",
        handler: crate::sessions::ipc::ipc_sessions_stop,
    },
    Owned {
        channel: "sessions:summaries",
        handler: crate::sessions::ipc::ipc_sessions_summaries,
    },
    Owned {
        channel: "sessions:targets",
        handler: crate::sessions::ipc::ipc_sessions_targets,
    },
    Owned {
        channel: "setup:cancel",
        handler: crate::tools::ipc::ipc_setup_cancel,
    },
    Owned {
        channel: "setup:get-state",
        handler: crate::tools::ipc::ipc_setup_get_state,
    },
    Owned {
        channel: "setup:git-aslr",
        handler: crate::tools::ipc::ipc_setup_git_aslr,
    },
    Owned {
        channel: "setup:retry",
        handler: crate::tools::ipc::ipc_setup_retry,
    },
    Owned {
        channel: "sidecar:default-workspace",
        handler: sidecar::ipc_default_workspace,
    },
    Owned {
        channel: "sidecar:restart",
        handler: sidecar::ipc_restart,
    },
    Owned {
        channel: "sidecar:select-project",
        handler: sidecar::ipc_select_project,
    },
    Owned {
        channel: "sidecar:set-project",
        handler: sidecar::ipc_set_project,
    },
    Owned {
        channel: "sidecar:status-get",
        handler: sidecar::ipc_status_get,
    },
    Owned {
        channel: "profiles:command",
        handler: crate::profiles::ipc::ipc_profiles_command,
    },
    Owned {
        channel: "sidebar-projects:command",
        handler: crate::routines::ipc::ipc_sidebar_projects_command,
    },
    Owned {
        channel: "vms:command",
        handler: crate::vms::ipc::ipc_vms_command,
    },
    Owned {
        channel: "ssh-tools:agent",
        handler: crate::ssh::ipc_agent,
    },
    Owned {
        channel: "ssh-tools:command",
        handler: crate::ssh::ipc_command,
    },
    Owned {
        channel: "ssh-tools:prompts",
        handler: crate::ssh::ipc_prompts,
    },
    Owned {
        channel: "stats:fetch",
        handler: crate::stats::ipc::ipc_stats_fetch,
    },
    Owned {
        channel: "system:notify",
        handler: crate::procs::ipc::ipc_system_notify,
    },
    Owned {
        channel: "system:open-path",
        handler: crate::procs::ipc::ipc_system_open_path,
    },
    Owned {
        channel: "system:reveal-path",
        handler: crate::procs::ipc::ipc_system_reveal_path,
    },
    Owned {
        channel: "tab:agent-close-answer",
        handler: tabs::ipc_agent_close_answer,
    },
    Owned {
        channel: "tab:close",
        handler: tabs::ipc_close,
    },
    Owned {
        channel: "tab:get-all",
        handler: tabs::ipc_get_all,
    },
    Owned {
        channel: "tab:get-session-owner",
        handler: tabs::ipc_get_session_owner,
    },
    Owned {
        channel: "tab:open-bot-chat",
        handler: tabs::ipc_open_bot_chat,
    },
    Owned {
        channel: "tab:reorder",
        handler: tabs::ipc_reorder,
    },
    Owned {
        channel: "tab:seen-since-run",
        handler: tabs::ipc_seen_since_run,
    },
    Owned {
        channel: "tab:set-active",
        handler: tabs::ipc_set_active,
    },
    Owned {
        channel: "tab:set-backend",
        handler: tabs::ipc_set_backend,
    },
    Owned {
        channel: "tab:set-view",
        handler: tabs::ipc_set_view,
    },
    Owned {
        channel: "tab:spawn",
        handler: tabs::ipc_spawn,
    },
    Owned {
        channel: "tabs:set-selection",
        handler: crate::accounts::ipc::ipc_tabs_set_selection,
    },
    Owned {
        channel: "terminal:request",
        handler: terminal::request,
    },
    Owned {
        channel: "terminal:shells",
        handler: terminal::shells,
    },
    Owned {
        channel: "trackers:accounts",
        handler: crate::routines::ipc::ipc_trackers_accounts,
    },
    Owned {
        channel: "trackers:command",
        handler: crate::routines::ipc::ipc_trackers_command,
    },
    Owned {
        channel: "transcription-target:command",
        handler: crate::transcription_target::ipc_command,
    },
    Owned {
        channel: "updater:apply",
        handler: updater::ipc_apply,
    },
    Owned {
        channel: "updater:authClear",
        handler: updater::ipc_auth_clear,
    },
    Owned {
        channel: "updater:authInfo",
        handler: updater::ipc_auth_info,
    },
    Owned {
        channel: "updater:authSave",
        handler: updater::ipc_auth_save,
    },
    Owned {
        channel: "updater:authTest",
        handler: updater::ipc_auth_test,
    },
    Owned {
        channel: "updater:check",
        handler: updater::ipc_check,
    },
    Owned {
        channel: "updater:download",
        handler: updater::ipc_download,
    },
    Owned {
        channel: "updater:getStatus",
        handler: updater::ipc_get_status,
    },
    Owned {
        channel: "updater:installMode",
        handler: updater::ipc_install_mode,
    },
    Owned {
        channel: "updater:localBuild",
        handler: updater::ipc_local_build,
    },
    Owned {
        channel: "updater:postpone",
        handler: updater::ipc_postpone,
    },
    Owned {
        channel: "usage:history",
        handler: crate::usage::ipc::ipc_usage_history,
    },
    Owned {
        channel: "usage:overview",
        handler: crate::usage::ipc::ipc_usage_overview,
    },
    Owned {
        channel: "usage:refresh",
        handler: crate::usage::ipc::ipc_usage_refresh,
    },
    Owned {
        channel: "web-push:test",
        handler: crate::web::ipc::ipc_web_push_test,
    },
    Owned {
        channel: "worktree-lifecycle:answer",
        handler: crate::worktree_prompts::ipc_answer,
    },
    Owned {
        channel: "worktree-lifecycle:prompts-get",
        handler: crate::worktree_prompts::ipc_prompts_get,
    },
    Owned {
        channel: "wsl-host:project-get",
        handler: sidecar::ipc_wsl_project_get,
    },
    Owned {
        channel: "wsl-host:project-set",
        handler: sidecar::ipc_wsl_project_set,
    },
];

/// Binary-payload channels (`bin` tail carried both ways alongside JSON args/value).
const OWNED_BIN: &[OwnedBin] = &[
    OwnedBin {
        channel: "fs:read-binary",
        handler: crate::fs::ipc::ipc_read_binary,
    },
    OwnedBin {
        channel: "fs:save-copy",
        handler: crate::fs::ipc::ipc_save_copy,
    },
    OwnedBin {
        channel: "fs:upload-to-host",
        handler: crate::fs::ipc::ipc_upload_to_host,
    },
    OwnedBin {
        channel: "prefs:set",
        handler: crate::prefs::ipc::ipc_set,
    },
];

/// Plumbing channels for main's tests (as `core.echo` is the wire's), served only when `ipc.start` asks for them.
const TEST_OWNED: &[Owned] = &[
    Owned {
        channel: "test:ipc.record",
        handler: |ctx, args| Box::pin(record(ctx.caller, args)),
    },
    Owned {
        channel: "test:ipc.recorded",
        handler: |ctx, _| Box::pin(recorded(ctx.caller)),
    },
];

const TEST_OWNED_BIN: &[OwnedBin] = &[OwnedBin {
    channel: "test:ipc.echo-bin",
    handler: |_ctx, args, bin| Box::pin(async move { Ok((Some(Value::Array(args)), bin)) }),
}];

struct Entry {
    dir: Dir,
    handler: ChannelHandler,
}

struct Item {
    dir: Dir,
    handler: ChannelHandler,
    ctx: IpcContext,
    args: Vec<Value>,
    bin: Option<Vec<u8>>,
    reply: oneshot::Sender<BinOutcome>,
}

#[derive(Default)]
struct State {
    /// None until `ipc.start`: a core started again has no table until the shell hands it the policy again.
    table: Option<HashMap<&'static str, Entry>>,
    user_data: Option<PathBuf>,
    lanes: HashMap<String, mpsc::UnboundedSender<Item>>,
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(Mutex::default);

fn state() -> MutexGuard<'static, State> {
    STATE.relock()
}

#[derive(Deserialize)]
struct PolicyEntry {
    dir: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StartParams {
    /// `IPC_POLICY` as main has it.
    policy: HashMap<String, PolicyEntry>,
    /// `<userData>` path for user-scoped stores owned by the core.
    #[serde(default)]
    user_data: Option<String>,
    #[serde(default)]
    test_channels: bool,
    #[serde(default)]
    window_creates: bool,
}

#[derive(Serialize)]
struct Served {
    channel: &'static str,
    dir: Dir,
}

#[derive(Serialize)]
struct StartResult {
    channels: Vec<Served>,
}

fn table_of(
    policy: &HashMap<String, PolicyEntry>,
    owned: impl Iterator<Item = (&'static str, ChannelHandler)>,
) -> Result<HashMap<&'static str, Entry>, Fault> {
    let mut table = HashMap::new();
    for (channel, handler) in owned {
        let dir = match policy.get(channel).map(|entry| entry.dir.as_str()) {
            Some("invoke") => Dir::Invoke,
            Some("send") => Dir::Send,
            _ => {
                return Err(Fault::new(
                    "ipc_policy_missing",
                    format!(
                        "{channel} is served by momo-core but IPC_POLICY lists it as no invoke or send channel",
                    ),
                ));
            }
        };
        table.insert(channel, Entry { dir, handler });
    }
    Ok(table)
}

fn start(call: &Call) -> Result<Reply, Fault> {
    let params: StartParams = call.params()?;
    let tests = if params.test_channels {
        TEST_OWNED
    } else {
        &[]
    };
    let tests_bin = if params.test_channels {
        TEST_OWNED_BIN
    } else {
        &[]
    };
    let entries = OWNED
        .iter()
        .chain(tests)
        .map(|entry| (entry.channel, ChannelHandler::Json(entry.handler)))
        .chain(
            OWNED_BIN
                .iter()
                .chain(tests_bin)
                .map(|entry| (entry.channel, ChannelHandler::Bin(entry.handler))),
        );
    let table = table_of(&params.policy, entries)?;
    let mut channels: Vec<Served> = table
        .iter()
        .map(|(channel, entry)| Served {
            channel,
            dir: entry.dir,
        })
        .collect();
    channels.sort_by_key(|served| served.channel);
    let mut guard = state();
    if params.window_creates {
        windows::attach(&call.events)?;
    }
    guard.table = Some(table);
    // The connection that started the IPC is the shell's: the core's pushes to every desktop window go on it.
    momo_base::ipc::pages::attach(call.events.clone());
    if let Some(dir) = params
        .user_data
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
    {
        crate::agent::ipc::configure_profile_dir(&dir);
        crate::accounts::configure_profile_dir(&dir);
        crate::agent::cli_manager::configure_profile_dir(&dir);
        // The routines' and bots' accounts read their secrets from the vault under it (`routines::accounts`).
        crate::routines::accounts::configure_user_data(&dir);
        // Local VMs a previous run left in flight are resolved now (cleanup, status), not at the page's first look.
        crate::vms::ipc::resume_at_start(&dir);
        guard.user_data = Some(dir);
    }
    Reply::json(&StartResult { channels })
}

#[derive(Deserialize)]
struct CallParams {
    caller: Caller,
    channel: String,
    dir: Dir,
    #[serde(default)]
    args: Vec<Value>,
}

#[derive(Serialize)]
struct CallResult {
    #[serde(skip_serializing_if = "Option::is_none")]
    value: Option<Value>,
}

/// `ipc.call`: takes the call's place in its caller's lane now, before the server reads the next line.
fn enqueue(call: Call) -> Answer {
    let placed = place(call);
    Box::pin(async move {
        let (value, bin) = placed?
            .await
            .map_err(|_| Fault::new("internal", "The call's lane ended before it answered"))??;
        let reply = Reply::json(&CallResult { value })?;
        Ok(match bin {
            Some(bin) => reply.with_bin(bin),
            None => reply,
        })
    })
}

fn place(call: Call) -> Result<oneshot::Receiver<BinOutcome>, Fault> {
    let params: CallParams = call.params()?;
    let mut state = state();
    let Some(table) = &state.table else {
        return Err(Fault::new(
            "ipc_not_started",
            "momo-core has not been handed IPC_POLICY",
        ));
    };
    let Some(entry) = table.get(params.channel.as_str()) else {
        return Err(Fault::new(
            "no_handler",
            format!("No handler registered for '{}'", params.channel),
        ));
    };
    if entry.dir != params.dir {
        let asked = match params.dir {
            Dir::Invoke => "invoke",
            Dir::Send => "send",
        };
        return Err(Fault::new(
            "ipc_direction",
            format!("{} is not a {asked} channel", params.channel),
        ));
    }
    let (reply, answer) = oneshot::channel();
    let key = params.caller.key.clone();
    let item = Item {
        dir: entry.dir,
        handler: entry.handler,
        ctx: IpcContext {
            caller: params.caller,
            user_data: state.user_data.clone(),
        },
        args: params.args,
        bin: call.bin,
        reply,
    };
    // Sent under the state's lock: a lane that finds its queue empty under the same lock ends, and the next call
    // makes a new one, so no call is ever left in a lane that already ended.
    let item = match state.lanes.get(&key) {
        Some(lane) => match lane.send(item) {
            Ok(()) => return Ok(answer),
            Err(mpsc::error::SendError(item)) => item,
        },
        None => item,
    };
    let (lane, queue) = mpsc::unbounded_channel();
    let _ = lane.send(item);
    state.lanes.insert(key.clone(), lane);
    tokio::spawn(run_lane(key, queue));
    Ok(answer)
}

async fn run_lane(key: String, mut queue: mpsc::UnboundedReceiver<Item>) {
    loop {
        let item = {
            let mut state = state();
            match queue.try_recv() {
                Ok(item) => item,
                Err(_) => {
                    state.lanes.remove(&key);
                    return;
                }
            }
        };
        let running: HandledBin = match item.handler {
            ChannelHandler::Json(handler) => {
                let fut = handler(item.ctx, item.args);
                Box::pin(async move { fut.await.map(|value| (value, None)) })
            }
            ChannelHandler::Bin(handler) => handler(item.ctx, item.args, item.bin),
        };
        match item.dir {
            Dir::Send => {
                let _ = item.reply.send(running.await);
            }
            Dir::Invoke => {
                let reply = item.reply;
                tokio::spawn(async move {
                    let _ = reply.send(running.await);
                });
            }
        }
    }
}

static RECORDS: LazyLock<Mutex<HashMap<String, Vec<Value>>>> = LazyLock::new(Mutex::default);

fn records() -> MutexGuard<'static, HashMap<String, Vec<Value>>> {
    RECORDS.relock()
}

/// `test:ipc.record (value, holdMs)`: records `value` for the caller after holding `holdMs`, so a later call of the
/// same caller that overtook it would be recorded first.
async fn record(caller: Caller, args: Vec<Value>) -> Result<Option<Value>, Fault> {
    let hold = args.get(1).and_then(Value::as_u64).unwrap_or(0);
    if hold > 0 {
        tokio::time::sleep(std::time::Duration::from_millis(hold)).await;
    }
    let value = args.into_iter().next().unwrap_or(Value::Null);
    records().entry(caller.key).or_default().push(value);
    Ok(Some(Value::Null))
}

async fn recorded(caller: Caller) -> Result<Option<Value>, Fault> {
    Ok(Some(Value::Array(
        records().get(&caller.key).cloned().unwrap_or_default(),
    )))
}

#[cfg(test)]
pub(crate) use momo_agent::TEST_LOCK;

/// Full `IPC_POLICY` map built from `channels.json` for tests that start the core's IPC table via `ipc.start`.
#[cfg(test)]
pub(crate) fn test_policy() -> serde_json::Map<String, Value> {
    let manifest: Value = serde_json::from_str(include_str!("channels.json")).unwrap();
    ["invoke", "send"]
        .into_iter()
        .flat_map(|dir| {
            manifest[dir]
                .as_array()
                .unwrap()
                .iter()
                .map(move |channel| {
                    (
                        channel.as_str().unwrap().to_owned(),
                        serde_json::json!({"dir": dir}),
                    )
                })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Deserialize)]
    struct Manifest {
        invoke: Vec<String>,
        send: Vec<String>,
    }

    fn policy(entries: &[(&str, &str)]) -> HashMap<String, PolicyEntry> {
        entries
            .iter()
            .map(|(channel, dir)| {
                (
                    channel.to_string(),
                    PolicyEntry {
                        dir: dir.to_string(),
                    },
                )
            })
            .collect()
    }

    /// The core's push to every desktop window goes on the connection that sent `ipc.start` (the shell's): a local VM
    /// recipe saved by a window is told as `pages.broadcast {channel: "vms:changed"}` with the state the call answered.
    #[tokio::test]
    async fn a_vm_change_is_broadcast_on_the_shells_connection() {
        let _guard = TEST_LOCK.lock().await;
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

        let user_data = tempfile::tempdir().unwrap();
        let (client, server_io) = tokio::io::duplex(1 << 16);
        let (server_read, server_write) = tokio::io::split(server_io);
        let server = tokio::spawn(crate::serve(server_read, server_write, crate::registry()));
        let (client_read, mut client_write) = tokio::io::split(client);
        let mut lines = tokio::io::BufReader::new(client_read);

        let desktop =
            serde_json::json!({"key": "w1", "window": 1, "connId": null, "deviceId": null});
        let recipe =
            serde_json::json!({"name": "Stub VM", "create": "create-vm", "destroy": "destroy-vm"});
        let frames = [
            serde_json::json!({"id": 1, "method": "ipc.start", "params": {"policy": Value::Object(test_policy()), "userData": user_data.path().to_string_lossy()}}),
            serde_json::json!({"id": 2, "method": "ipc.call", "params": {"caller": desktop, "channel": "vms:command", "dir": "invoke", "args": [{"action": "saveRecipe", "recipe": recipe}]}}),
        ];
        for frame in frames {
            client_write
                .write_all(format!("{frame}\n").as_bytes())
                .await
                .unwrap();
        }
        client_write.shutdown().await.unwrap();

        let (mut answers, mut broadcasts) = (HashMap::new(), Vec::new());
        let mut line = String::new();
        while lines.read_line(&mut line).await.unwrap() > 0 {
            let frame: Value = serde_json::from_str(&line).unwrap();
            if let Some(id) = frame.get("id").and_then(Value::as_u64) {
                answers.insert(id, frame);
            } else if frame["event"] == "pages.broadcast" {
                broadcasts.push(frame["data"].clone());
            }
            line.clear();
        }
        server.await.unwrap().unwrap();

        assert_eq!(answers[&2]["ok"], true, "{}", answers[&2]);
        let state = &answers[&2]["result"]["value"]["state"];
        assert_eq!(state["recipes"][0]["name"], "Stub VM");
        assert_eq!(
            broadcasts,
            [serde_json::json!({"channel": "vms:changed", "data": state})]
        );
    }

    #[test]
    fn channels_json_matches_owned() {
        let manifest: Manifest = serde_json::from_str(include_str!("channels.json")).unwrap();
        let mut listed: Vec<&str> = manifest
            .invoke
            .iter()
            .chain(manifest.send.iter())
            .map(String::as_str)
            .collect();
        listed.sort();
        let mut owned: Vec<&str> = OWNED
            .iter()
            .map(|entry| entry.channel)
            .chain(OWNED_BIN.iter().map(|entry| entry.channel))
            .collect();
        owned.sort();
        assert_eq!(listed, owned);
    }

    #[test]
    fn a_served_channel_takes_its_direction_from_the_policy() {
        let table = table_of(
            &policy(&[("test:ipc.record", "send"), ("test:ipc.recorded", "invoke")]),
            TEST_OWNED
                .iter()
                .map(|entry| (entry.channel, ChannelHandler::Json(entry.handler))),
        )
        .unwrap();
        assert_eq!(table["test:ipc.record"].dir, Dir::Send);
        assert_eq!(table["test:ipc.recorded"].dir, Dir::Invoke);
    }

    #[test]
    fn a_served_channel_the_policy_does_not_list_refuses_the_start() {
        for dir in [None, Some("push")] {
            let entries: Vec<(&str, &str)> = match dir {
                Some(dir) => vec![("test:ipc.record", dir), ("test:ipc.recorded", "invoke")],
                None => vec![("test:ipc.recorded", "invoke")],
            };
            let fault = table_of(
                &policy(&entries),
                TEST_OWNED
                    .iter()
                    .map(|entry| (entry.channel, ChannelHandler::Json(entry.handler))),
            )
            .err()
            .unwrap();
            assert_eq!(fault.code, "ipc_policy_missing");
            assert!(
                fault.message.starts_with("test:ipc.record "),
                "{}",
                fault.message
            );
        }
    }

    #[tokio::test]
    async fn a_callers_sends_run_in_the_order_its_lines_came() {
        let _guard = TEST_LOCK.lock().await;
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
        let (client, server_io) = tokio::io::duplex(1 << 16);
        let (server_read, server_write) = tokio::io::split(server_io);
        let server = tokio::spawn(crate::serve(server_read, server_write, crate::registry()));
        let (client_read, mut client_write) = tokio::io::split(client);
        let mut lines = tokio::io::BufReader::new(client_read);
        let mut policy_map = test_policy();
        policy_map.insert("test:ipc.record".into(), serde_json::json!({"dir": "send"}));
        policy_map.insert(
            "test:ipc.recorded".into(),
            serde_json::json!({"dir": "invoke"}),
        );
        policy_map.insert(
            "test:ipc.echo-bin".into(),
            serde_json::json!({"dir": "invoke"}),
        );
        let policy = Value::Object(policy_map);
        let caller = r#"{"key":"order-test","window":1,"connId":null}"#;
        let input = format!(
            "{{\"id\":1,\"method\":\"ipc.start\",\"params\":{{\"policy\":{policy},\"testChannels\":true}}}}\n\
             {{\"id\":2,\"method\":\"ipc.call\",\"params\":{{\"caller\":{caller},\"channel\":\"test:ipc.record\",\"dir\":\"send\",\"args\":[1,50]}}}}\n\
             {{\"id\":3,\"method\":\"ipc.call\",\"params\":{{\"caller\":{caller},\"channel\":\"test:ipc.record\",\"dir\":\"send\",\"args\":[2,0]}}}}\n\
             {{\"id\":4,\"method\":\"ipc.call\",\"params\":{{\"caller\":{caller},\"channel\":\"test:ipc.recorded\",\"dir\":\"invoke\",\"args\":[]}}}}\n\
             {{\"id\":5,\"method\":\"ipc.call\",\"params\":{{\"caller\":{caller},\"channel\":\"test:ipc.record\",\"dir\":\"invoke\",\"args\":[]}}}}\n"
        );
        client_write.write_all(input.as_bytes()).await.unwrap();
        client_write.shutdown().await.unwrap();
        let mut answers = HashMap::new();
        let mut line = String::new();
        while lines.read_line(&mut line).await.unwrap() > 0 {
            let frame: Value = serde_json::from_str(&line).unwrap();
            if let Some(id) = frame.get("id").and_then(Value::as_u64) {
                answers.insert(id, frame);
            }
            line.clear();
        }
        server.await.unwrap().unwrap();
        assert_eq!(answers[&4]["result"]["value"], serde_json::json!([1, 2]));
        assert_eq!(answers[&5]["error"]["code"], "ipc_direction");
    }

    #[tokio::test]
    async fn ipc_call_round_trips_binary_tail_and_empty_bin() {
        let _guard = TEST_LOCK.lock().await;
        use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
        let (client, server_io) = tokio::io::duplex(1 << 16);
        let (server_read, server_write) = tokio::io::split(server_io);
        let server = tokio::spawn(crate::serve(server_read, server_write, crate::registry()));
        let (client_read, mut client_write) = tokio::io::split(client);
        let mut reader = tokio::io::BufReader::new(client_read);
        let mut policy_map = test_policy();
        policy_map.insert("test:ipc.record".into(), serde_json::json!({"dir": "send"}));
        policy_map.insert(
            "test:ipc.recorded".into(),
            serde_json::json!({"dir": "invoke"}),
        );
        policy_map.insert(
            "test:ipc.echo-bin".into(),
            serde_json::json!({"dir": "invoke"}),
        );
        let policy = Value::Object(policy_map);
        let caller = r#"{"key":"bin-test","window":1,"connId":null}"#;
        let payload = [0u8, 1, 2, 128, 255];
        let start = format!(
            "{{\"id\":1,\"method\":\"ipc.start\",\"params\":{{\"policy\":{policy},\"testChannels\":true}}}}\n"
        );
        let req_bytes = format!(
            "{{\"id\":2,\"method\":\"ipc.call\",\"params\":{{\"caller\":{caller},\"channel\":\"test:ipc.echo-bin\",\"dir\":\"invoke\",\"args\":[{{\"data\":{{\"$binRef\":[0,5]}}}}]}},\"bin\":5}}\n"
        );
        let req_empty = format!(
            "{{\"id\":3,\"method\":\"ipc.call\",\"params\":{{\"caller\":{caller},\"channel\":\"test:ipc.echo-bin\",\"dir\":\"invoke\",\"args\":[{{\"data\":{{\"$binRef\":[0,0]}}}}]}},\"bin\":0}}\n"
        );
        client_write.write_all(start.as_bytes()).await.unwrap();
        client_write.write_all(req_bytes.as_bytes()).await.unwrap();
        client_write.write_all(&payload).await.unwrap();
        client_write.write_all(req_empty.as_bytes()).await.unwrap();
        client_write.shutdown().await.unwrap();

        let mut answers: HashMap<u64, (Value, Option<Vec<u8>>)> = HashMap::new();
        let mut line = Vec::new();
        loop {
            line.clear();
            if reader.read_until(b'\n', &mut line).await.unwrap() == 0 {
                break;
            }
            let frame: Value = serde_json::from_slice(&line).unwrap();
            let bin = match frame["bin"].as_u64() {
                Some(len) => {
                    let mut buf = vec![0u8; usize::try_from(len).unwrap()];
                    if !buf.is_empty() {
                        reader.read_exact(&mut buf).await.unwrap();
                    }
                    Some(buf)
                }
                None => None,
            };
            if let Some(id) = frame.get("id").and_then(Value::as_u64) {
                answers.insert(id, (frame, bin));
            }
        }
        server.await.unwrap().unwrap();
        assert_eq!(answers[&2].0["ok"], true);
        assert_eq!(answers[&2].1.as_deref(), Some(&payload[..]));
        assert_eq!(answers[&3].0["ok"], true);
        assert_eq!(answers[&3].1, Some(Vec::new()));
    }
}
