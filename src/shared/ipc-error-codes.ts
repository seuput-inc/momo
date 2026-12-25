/**
 * Stable codes for main-process failures the renderer shows to the user.
 * Main keeps an English text for logs; the renderer maps the code to its own
 * localized sentence (`ipcError.<code>` in the locale files) and keeps the
 * English text only as the toast's or banner's raw detail line.
 *
 * Two carriers, one parser:
 * - result objects (`RpcResponseError`, `IpcOpenPathResult`, …) set `code`;
 * - `ipcMain.handle` throws, where Electron forwards only the message, use
 *   `codedError()`, which prefixes the message with `[code] `.
 */

export const IPC_ERROR_CODES = [
	"invalid_session_path",
	"wsl_session_unavailable",
	// A tab asked for an agent backend this build does not know, or a resume handle that does not name its conversation.
	"invalid_agent_backend",
	"wsl_host_local_only",
	"wsl_project_unavailable",
	// Local profiles and moving a project between them (core `profiles/`, main sidebar-projects.ts).
	"profile_remote_refused",
	"profile_not_found",
	"profile_protected",
	"profile_not_empty",
	"profile_name_invalid",
	"profile_name_taken",
	"profile_stale",
	"profile_project_conflict",
	"profile_project_busy",
	"profile_project_foreign",
	"profile_path_invalid",
	"profile_limit",
	"profile_unreadable",
	"profile_confirm_required",
	// Local VM recipes and the VMs they own (core `vms/`): refusals of the page's requests.
	"vms_unavailable",
	"vm_remote_refused",
	"vm_id_invalid",
	"vm_not_found",
	"vm_recipe_not_found",
	"vm_recipe_invalid",
	"vm_recipe_untrusted",
	"vm_recipe_changed",
	"vm_recipe_conflict",
	"vm_recipe_in_use",
	"vm_repo_missing",
	"vm_path_invalid",
	"vm_unreadable",
	"vm_limit",
	"vm_busy",
	"vm_state",
	"vm_confirm_required",
	"session_running",
	"session_deleted",
	"session_folder_missing",
	"worktree_removing",
	"session_delete_cancelled",
	"session_name_empty",
	"session_starting",
	"login_in_progress",
	"session_owned_elsewhere",
	// The tab went on in another session while a turn asked for in the one before was starting.
	"session_changed",
	"session_kind_mismatch",
	"session_open_in_tab",
	"handoff_project_missing",
	"handoff_pending",
	"handoff_failed",
	"view_ended",
	"session_hidden",
	"session_not_open",
	// A Provider CLI / Direct API session asked for what only an omp session file can do (move, hand-off, a transcript).
	"native_session_unsupported",
	"no_messages",
	"sidecar_not_connected",
	"sidecar_not_ready",
	"model_selection_unconfirmed",
	"needs_account",
	"no_workspace",
	"path_escapes_workspace",
	"file_not_found",
	"not_a_directory",
	"empty_path",
	"not_absolute_path",
	"not_a_file",
	"image_too_large",
	"unsupported_image",
	"file_too_large",
	// A paired host refused a file attached to a prompt there (its daily upload limit, an empty file).
	"upload_refused",
	// The disk of the computer a file goes to has no room for it.
	"disk_full",
	"path_escapes_roots",
	"unknown_tab",
	"no_window",
	"invalid_path",
	"invalid_regex",
	"changed_on_disk",
	// A save refused rather than dropping what its file has: read-only, other hard links, or an owner, permissions or
	// attributes the saved file could not keep (F01).
	"read_only",
	"hard_linked",
	"metadata_not_kept",
	"invalid_stats_path",
	"invalid_preference_key",
	"invalid_launch_profile",
	"editor_unset",
	"benchmark_model_count",
	"benchmark_invalid_model",
	"benchmark_invalid_option",
	"benchmark_running",
	"model_setup_running",
	"model_setup_invalid",
	"model_setup_no_plan",
	"provider_id_builtin",
	"provider_builtin_delete",
	"stats_not_ready",
	"stats_api_error",
	// A prompt names an attached file that was swept or taken (ipc.ts): nothing is sent, the detail names the files.
	"attachment_gone",
	"safe_storage_unavailable",
	// macOS would ask for the login password to open the keychain item (src/shared/keychain.ts): no secret is stored this run.
	"keychain_would_ask",
	// LocalCommandError codes (src/main/local) that reach toasts unchanged.
	"busy",
	"gh_missing",
	"gh_unauthenticated",
	"no_github_remote",
	"not_a_repo",
	"exists",
	// A move's undo: the entry at the moved place is another one now (F02).
	"entry_changed",
	// A move's undo: the folder the entry left is another folder now (F02).
	"folder_changed",
	// A move whose answer was lost: the host still runs it, or it never arrived and never will run (F02).
	"operation_pending",
	"operation_unknown",
	"invalid_name",
	"not_a_worktree",
	"path_outside",
	"worktree_create_failed",
	"pr_not_found",
	"pr_draft_failed",
	"pr_create_failed",
	"pr_checkout_failed",
	"pr_merge_failed",
	"pr_review_failed",
	"pr_edit_failed",
	"git_failed",
	"push_rejected",
	"no_remote",
	"detached_head",
	"nothing_staged",
	"commit_message_failed",
	// The commit-message button with Credit use off: the plan is spent, or the tab's omp could not check it.
	"credit_spend_off",
	"branch_checked_out",
	"unsupported",
	"invalid_content",
	"invalid_scope",
	"not_editable",
	"source_unavailable",
	"stale_cursor",
	"oauth_busy",
	"update_check_failed",
	"worktree_outside_root",
	"worktree_dirty",
	"worktree_remove_failed",
	"bridge_unavailable",
	"unsupported_omp",
	// Remote devices (src/main/remote): link failures, and a host's refusal (protocol.ts REFUSAL_CODES).
	"remote_offline",
	// A request the host did not answer in time: it may still have done it.
	"remote_timeout",
	"remote_unknown_device",
	"remote_path_native",
	"remote_unreachable",
	"remote_protocol",
	"remote_not_tailnet",
	"remote_no_identity",
	"remote_not_allowed",
	"remote_blocked",
	"remote_declined",
	"remote_key_mismatch",
	"remote_tailscale_off",
	// A paired device's daily model-use limit on this host is used up (remote/peer-quota.ts).
	"remote_limit_reached",
	"quota_duplicate",
	// A device asked a host to install its update (machine-services.ts desktopUpdate).
	"host_busy",
	"update_not_ready",
	// Another window that shows the tab answered this ask or approval first (multi-viewer, sidecar-pool.ts).
	"already_answered",
	"being_answered",
	// A paired web device asked for something its grants or the web policy do not allow (main/web/ws-router.ts).
	"web_forbidden",
	// A paired host has no browser relay running for the tab a device's Preview page tunnels to (host-services.ts `host.previewRelay.*`).
	"relay_unavailable",
	// A paired host's tab runs no browser sign-in waiting for the callback a device's browser brought back (host-services.ts `host.signIn.callback`).
	"sign_in_unavailable",
	// Linear or Jira refused, paused, could not be reached or failed (core `trackers/`, `routines/accounts/trackers.rs`).
	"tracker_auth",
	"tracker_rate_limited",
	"tracker_network",
	"tracker_forbidden",
	"tracker_failed",
	"tracker_busy",
	// A paired host's tab has no process listening on the port a device's Preview asked for (host-services.ts `host.portTunnel.*`).
	"port_unavailable",
	// A paired worker's result artifact (core `agentctl/service/paired_artifacts.rs`, `remotebytes/artifact.rs`): a path
	// outside the worktree or a reader it is not shared with, a recalled one, a late result of a cancelled or superseded
	// dispatch, bytes that do not match their SHA-256, a file the worktree lacks, a ledger that cannot be read.
	"artifact_denied",
	"artifact_revoked",
	"artifact_stale",
	"artifact_corrupt",
	"artifact_missing",
	"artifact_unavailable",
	// The owner's change to a bot group the core refused (core `agentctl/service/work/rooms.rs`).
	"room_gone",
	"room_name_taken",
	"room_needs_bot",
	"room_full",
	"room_bot_unknown",
	"room_bot_grouped",
	// A post of a paired computer's owner to a bot that takes no messages from there; a group whose computer is away or
	// runs a Momo that does not share its groups (core `agentctl/service/work/rooms_shared.rs`).
	"room_bot_reach",
	"room_host_offline",
	"room_host_old",
] as const;

export type IpcErrorCode = (typeof IPC_ERROR_CODES)[number];

const KNOWN_CODES: readonly string[] = IPC_ERROR_CODES;
/** `[code] ` marker at the start of a message (after Electron's own prefixes). */
const CODED_MESSAGE = /\[([a-z_]+)\] /g;

export function isIpcErrorCode(value: unknown): value is IpcErrorCode {
	return typeof value === "string" && KNOWN_CODES.includes(value);
}

/** An Error whose code survives Electron's message-only IPC serialization. */
export function codedError(code: IpcErrorCode, message: string): Error {
	return new Error(`[${code}] ${message}`);
}

/** The code of a failure: a result object's `code` field, or a `[code]` marker in an error message. */
export function ipcErrorCode(error: unknown): IpcErrorCode | undefined {
	if (error == null) return undefined;
	if (typeof error === "object" && !(error instanceof Error)) {
		if ("code" in error && isIpcErrorCode(error.code)) return error.code;
		return "error" in error && typeof error.error === "string" ? ipcErrorCode(error.error) : undefined;
	}
	// A paired host's code may follow one this page does not word (`[port_error] [slow_host] …`).
	for (const [, code] of (error instanceof Error ? error.message : String(error)).matchAll(CODED_MESSAGE))
		if (isIpcErrorCode(code)) return code;
	return undefined;
}
