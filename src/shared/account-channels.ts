/**
 * Direct `Route::Core` IPC channel names and zero-dependency helpers for
 * registered accounts, orchestration, and atomic per-tab selection.
 *
 * Kept dependency-free (no `zod` / `zod/mini`) so first-screen modules
 * (`omp-api.ts`, `ipc-policy.ts`, `ComposerToolbar.tsx`) never pull schema code
 * into the initial renderer bundle.
 */

import type { IpcAgentBackendId } from "./ipc-types";

export const ACCOUNTS_LIST = "accounts:list";
export const ACCOUNTS_PROBE_HOST = "accounts:probe-host";
export const ACCOUNTS_ADD_CLI_START = "accounts:add-cli-start";
export const ACCOUNTS_ADD_CLI_CANCEL = "accounts:add-cli-cancel";
export const ACCOUNTS_CLI_LOGIN_STATUS = "accounts:cli-login-status";
export const ACCOUNTS_ADD_API = "accounts:add-api";
export const ACCOUNTS_ADD_OMP = "accounts:add-omp";
export const ACCOUNTS_UPDATE = "accounts:update";
export const ACCOUNTS_VERIFY = "accounts:verify";
export const ACCOUNTS_REMOVE = "accounts:remove";
export const ORCHESTRATION_GET = "orchestration:get";
export const ORCHESTRATION_UPDATE = "orchestration:update";
export const TABS_SET_SELECTION = "tabs:set-selection";

/** Main → renderer cross-window sync push channels. */
export const ACCOUNTS_CHANGED = "accounts:changed";
export const ORCHESTRATION_CHANGED = "orchestration:changed";

export const ACCOUNT_IPC_CHANNELS = [
	ACCOUNTS_LIST,
	ACCOUNTS_PROBE_HOST,
	ACCOUNTS_ADD_CLI_START,
	ACCOUNTS_ADD_CLI_CANCEL,
	ACCOUNTS_CLI_LOGIN_STATUS,
	ACCOUNTS_ADD_API,
	ACCOUNTS_ADD_OMP,
	ACCOUNTS_UPDATE,
	ACCOUNTS_VERIFY,
	ACCOUNTS_REMOVE,
	ORCHESTRATION_GET,
	ORCHESTRATION_UPDATE,
	TABS_SET_SELECTION,
] as const;

export const ACCOUNT_IPC_EVENTS = [ACCOUNTS_CHANGED, ORCHESTRATION_CHANGED] as const;

export type AccountRuntimeKind = "provider_cli" | "direct_api" | "omp";

/** Stable string key for an `IpcAgentBackendId` without importing `agent-backends.ts`. */
export function ipcBackendKey(id: IpcAgentBackendId): string {
	if (id.kind === "omp") return "omp";
	return `${id.kind}:${id.provider}`;
}

/** Provider mark id recognized by `ProviderMark`, or null for non-vendor runtimes. */
export function ipcBackendProviderMarkId(id: IpcAgentBackendId): string | null {
	if (id.kind === "omp") return null;
	if (id.kind === "provider_cli") {
		if (id.provider === "claude_code") return "anthropic";
		if (id.provider === "codex") return "openai";
		if (id.provider === "antigravity") return "antigravity-cli";
		return null;
	}
	if (id.provider === "anthropic") return "anthropic";
	if (id.provider === "open_ai") return "openai";
	if (id.provider === "google") return "google";
	if (id.provider === "open_router") return "openrouter";
	return null;
}

/** Human-readable backend display name (zero-dependency mirror of `BACKEND_DISPLAY_META`). */
export function ipcBackendDisplayName(id: IpcAgentBackendId): string {
	if (id.kind === "omp") return "OMP";
	if (id.kind === "provider_cli") {
		if (id.provider === "claude_code") return "Claude Code";
		if (id.provider === "codex") return "Codex CLI";
		if (id.provider === "antigravity") return "Antigravity CLI";
		return "Generic PTY";
	}
	if (id.provider === "anthropic") return "Anthropic API";
	if (id.provider === "open_ai") return "OpenAI API";
	if (id.provider === "google") return "Google Gemini API";
	if (id.provider === "open_router") return "OpenRouter API";
	return "OpenAI-Compatible API";
}

export function ipcBackendRuntimeKind(id: IpcAgentBackendId): AccountRuntimeKind {
	return id.kind;
}

export function ipcBackendsEqual(
	a: IpcAgentBackendId | null | undefined,
	b: IpcAgentBackendId | null | undefined,
): boolean {
	if (!a || !b) return false;
	return ipcBackendKey(a) === ipcBackendKey(b);
}

/** Zero-dependency default orchestration config for first-screen stores (no `zod/mini` import). */
export function emptyOrchestrationConfig() {
	return {
		defaultCoordinator: null,
		worker: null,
		review: null,
		fastHelper: null,
		fallback: {
			enabled: false,
			triggers: ["rate_limit", "quota_exhausted", "overloaded"] as Array<
				"rate_limit" | "quota_exhausted" | "auth_error" | "overloaded" | "unavailable"
			>,
			defaultChain: [] as Array<{ accountId: string; modelId: string; subProvider?: string | null }>,
			roleChains: {} as Record<string, Array<{ accountId: string; modelId: string; subProvider?: string | null }>>,
		},
	};
}
