/**
 * Direct `Route::Core` IPC channel names for the 3-backend multi-agent runtime.
 * Kept in its own dependency-free module so `src/shared/omp-api.ts` and `src/main/web/ipc-policy.ts`
 * never pull `src/shared/agent-backends.ts` (`zod/mini` schemas) onto the first screen.
 */

import type { IpcAgentBackendId } from "./ipc-types";

export const AGENT_LIST_BACKENDS = "agent:list-backends";
export const AGENT_DETECT_BACKENDS = "agent:detect-backends";
export const AGENT_RESOLVE_BACKEND = "agent:resolve-backend";
export const AGENT_HEALTH_CHECK = "agent:health-check";

/** Preference key storing the user's selected default execution backend (`BackendId`). */
export const DEFAULT_AGENT_BACKEND_PREF = "defaultAgentBackend";

/** Lightweight zero-dependency runtime validator for wire/pref `IpcAgentBackendId` values. */
export function parseIpcAgentBackendId(value: unknown): IpcAgentBackendId | undefined {
	if (typeof value !== "object" || value === null) return undefined;
	const { kind, provider } = value as { kind?: unknown; provider?: unknown };
	if (kind === "omp") return { kind: "omp" };
	if (
		kind === "provider_cli" &&
		(provider === "claude_code" || provider === "codex" || provider === "antigravity" || provider === "generic_pty")
	) {
		return { kind: "provider_cli", provider };
	}
	if (
		kind === "direct_api" &&
		(provider === "anthropic" ||
			provider === "open_ai" ||
			provider === "google" ||
			provider === "open_router" ||
			provider === "open_ai_compatible")
	) {
		return { kind: "direct_api", provider };
	}
	return undefined;
}
