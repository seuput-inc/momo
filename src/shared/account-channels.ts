/**
 * Direct `Route::Core` IPC channel names and zero-dependency helpers for
 * registered accounts, orchestration, and atomic per-tab selection.
 *
 * Kept dependency-free (no `zod` / `zod/mini`) so first-screen modules
 * (`omp-api.ts`, `ipc-policy.ts`, `ComposerToolbar.tsx`) never pull schema code
 * into the initial renderer bundle.
 */

import { BOT_CONNECTORS_COMMAND } from "./bot-connector-channels";
import type { IpcAgentBackendId } from "./ipc-types";
import { MAIL_ACCOUNTS_COMMAND } from "./mail-accounts";
import { TRACKERS_COMMAND } from "./tracker-channels";
import { USAGE_HISTORY, USAGE_OVERVIEW, USAGE_REFRESH } from "./usage-overview";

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

export const REMOTE_ACCOUNTS = "remote:accounts";

/** The accounts a host's bots and schedules use are only listed for a peer (`listing` in host_call.rs). */
const PAIRED_LISTINGS = new Map([
	[BOT_CONNECTORS_COMMAND, "list"],
	[MAIL_ACCOUNTS_COMMAND, "list"],
	[TRACKERS_COMMAND, "state"],
]);

function listsAccounts(channel: unknown, args: unknown): boolean {
	const action = typeof channel === "string" && PAIRED_LISTINGS.get(channel);
	return !!action && JSON.stringify(args) === JSON.stringify([{ action }]);
}

/** A peer cannot invoke tab operations, resolve secrets, or redirect an existing key to a new endpoint. */
export function pairedAccountRequest(raw: unknown): { channel: string; args: unknown[] } {
	if (
		!raw ||
		typeof raw !== "object" ||
		!("channel" in raw) ||
		!("args" in raw) ||
		(raw.channel !== USAGE_OVERVIEW &&
			raw.channel !== USAGE_HISTORY &&
			raw.channel !== USAGE_REFRESH &&
			!listsAccounts(raw.channel, raw.args) &&
			!ACCOUNT_IPC_CHANNELS.some(c => c !== TABS_SET_SELECTION && c === raw.channel)) ||
		typeof raw.channel !== "string" ||
		!Array.isArray(raw.args) ||
		raw.args.length > 1 ||
		(raw.channel === ACCOUNTS_UPDATE && raw.args[0] && "customBaseUrl" in Object(raw.args[0]))
	)
		throw new Error("Invalid paired account operation");
	return { channel: raw.channel, args: raw.args };
}

export type AccountRuntimeKind = "provider_cli" | "direct_api" | "omp";

/** Stable string key for an `IpcAgentBackendId` without importing `agent-backends.ts`. */
export function ipcBackendKey(id: IpcAgentBackendId): string {
	if (id.kind === "omp") return "omp";
	return `${id.kind}:${id.provider}`;
}

const PROVIDER_MARK_MAP: Record<string, string> = {
	claude_code: "anthropic",
	codex: "openai",
	antigravity: "antigravity-cli",
	anthropic: "anthropic",
	open_ai: "openai",
	google: "google",
	open_router: "openrouter",
};

const DISPLAY_NAME_MAP: Record<string, string> = {
	claude_code: "Claude Code",
	codex: "Codex CLI",
	antigravity: "Antigravity CLI",
	generic_pty: "Generic PTY",
	anthropic: "Anthropic API",
	open_ai: "OpenAI API",
	google: "Google Gemini API",
	open_router: "OpenRouter API",
	open_ai_compatible: "OpenAI-Compatible API",
};

/** Provider mark id recognized by `ProviderMark`, or null for non-vendor runtimes. */
export function ipcBackendProviderMarkId(id: IpcAgentBackendId): string | null {
	return id.kind === "omp" ? null : (PROVIDER_MARK_MAP[id.provider] ?? null);
}

/** Human-readable backend display name (zero-dependency mirror of `BACKEND_DISPLAY_META`). */
export function ipcBackendDisplayName(id: IpcAgentBackendId): string {
	return id.kind === "omp" ? "OMP" : (DISPLAY_NAME_MAP[id.provider] ?? "OpenAI-Compatible API");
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
		rotateOnUsageLimit: true,
		rotationStrategy: "quota" as "quota" | "drain",
		defaultCoordinator: null,
		worker: null,
		review: null,
		fastHelper: null,
		design: null,
		image: null,
		curator: null,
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
