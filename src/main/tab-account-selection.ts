/**
 * Shared atomic per-tab account & model selection handler wired to Rust Core's
 * `tabs.ipcPort.setSelection` (`crates/core/src/ipc/tabs.rs:forward_set_selection`).
 *
 * Registers ZERO page IPC channels — Rust `momo-core` (`Route::Core`) is the sole
 * authoritative owner of `tabs:set-selection` and all `accounts:*` / `orchestration:*` channels.
 */

import { ipcBackendsEqual } from "../shared/account-channels";
import type { AccountsTabSelectionRequest, AccountsTabSelectionResponse } from "../shared/accounts";
import { parseIpcAgentBackendId } from "../shared/agent-backend-channels";
import type { IpcAgentBackendId } from "../shared/ipc-types";
import type { SidecarPool } from "./sidecar-pool";
import type { IpcCaller } from "./web/ipc-registry";

export type TabSelectionPool = Pick<SidecarPool, "sidecarForTab" | "setTabBackend" | "tabInventory" | "resumeFacts"> & {
	recordTabSelection?: SidecarPool["recordTabSelection"];
};

/** Fully resolved runtime selection binding a registered account, backend, model, and isolated env. */
export interface ResolvedAccountSelection {
	accountId: string;
	backend: IpcAgentBackendId;
	modelId: string;
	subProvider: string | null;
	provider: string;
	/** Model spec forwarded to sidecar/runtime (`subProvider/modelId` for OMP, raw native ID otherwise). */
	modelSpec: string;
	/** Isolated per-account environment variables (never leaked over IPC). */
	env: Record<string, string>;
}

/** Payload forwarded by Rust Core's `tabs.ipcPort.setSelection` (`crates/core/src/accounts/ipc.rs`). */
export interface TabPortSelectionPayload extends AccountsTabSelectionRequest {
	/** Resolved authoritative backend supplied by Rust Core `forward_set_selection`. */
	backend?: IpcAgentBackendId;
	/** Resolved authoritative isolated env supplied by Rust Core `forward_set_selection`. */
	isolatedEnv?: Record<string, string>;
}

function isTabRunning(sidecarPool: TabSelectionPool, tabId: string): boolean {
	if (sidecarPool.tabInventory().some(tab => tab.tabId === tabId && tab.inFlight)) return true;
	if (sidecarPool.resumeFacts().some(fact => fact.tabId === tabId && (fact.running || fact.awaitingUi))) return true;
	return false;
}

/**
 * Applies a Rust-validated `(tabId, accountId, backend, modelId, subProvider, isolatedEnv)`
 * selection onto the target window's tab in `SidecarPool`, enforcing window ownership and
 * active-turn busy guards before mutating the sidecar.
 */
export async function applyTabAccountSelection(
	caller: Pick<IpcCaller, "win">,
	request: TabPortSelectionPayload | undefined,
	deps: {
		sidecarPool: TabSelectionPool;
		resolveAccountSelection?: (ref: {
			accountId: string;
			modelId?: string;
			subProvider?: string | null;
		}) => ResolvedAccountSelection | undefined;
	},
): Promise<AccountsTabSelectionResponse> {
	if (
		!request ||
		typeof request.tabId !== "string" ||
		!request.tabId ||
		typeof request.accountId !== "string" ||
		!request.accountId ||
		typeof request.modelId !== "string" ||
		!request.modelId
	) {
		return { ok: false, error: "Invalid tab selection request" };
	}
	if (!caller.win) {
		return { ok: false, error: "No active window for tab selection" };
	}

	const { sidecarPool } = deps;
	const sidecar = sidecarPool.sidecarForTab(caller.win, request.tabId);
	if (!sidecar) {
		return { ok: false, error: "tab_not_found" };
	}
	if (isTabRunning(sidecarPool, request.tabId)) {
		return { ok: false, error: "busy" };
	}

	const parsedBackend = parseIpcAgentBackendId(request.backend);
	let resolved: ResolvedAccountSelection | undefined;
	if (parsedBackend) {
		const rawSub = typeof request.subProvider === "string" ? request.subProvider.trim() : "";
		const isOpenRouterSelf =
			parsedBackend.kind === "direct_api" &&
			parsedBackend.provider === "open_router" &&
			(rawSub.toLowerCase() === "open_router" || rawSub.toLowerCase() === "openrouter");
		const subProvider = rawSub && !isOpenRouterSelf ? rawSub : null;
		const provider = subProvider ?? (parsedBackend.kind === "omp" ? "omp" : parsedBackend.provider);
		const modelSpec =
			parsedBackend.kind === "omp" && subProvider && !request.modelId.includes("/")
				? `${subProvider}/${request.modelId}`
				: request.modelId;
		resolved = {
			accountId: request.accountId,
			backend: parsedBackend,
			modelId: request.modelId,
			subProvider,
			provider,
			modelSpec,
			env: request.isolatedEnv ? { ...request.isolatedEnv } : {},
		};
	} else if (deps.resolveAccountSelection) {
		resolved = deps.resolveAccountSelection({
			accountId: request.accountId,
			modelId: request.modelId,
			subProvider: request.subProvider ?? null,
		});
	}

	if (!resolved) {
		return { ok: false, error: "Account not found" };
	}

	const wasNeedsAccount = sidecar.needsAccount === true;
	const backendChanged = !ipcBackendsEqual(sidecar.backend, resolved.backend);
	const accountChanged =
		wasNeedsAccount || (sidecar.accountId !== undefined && sidecar.accountId !== resolved.accountId);

	if (backendChanged) {
		// Never mutate sidecar account/model/env before the pool accepts the backend switch.
		const switched = sidecarPool.setTabBackend(caller.win, request.tabId, resolved.backend);
		if (!switched) {
			return { ok: false, error: "Failed to switch tab backend" };
		}
		sidecar.applyAccountSelection?.({
			accountId: resolved.accountId,
			backend: resolved.backend,
			model: resolved.modelSpec,
			subProvider: resolved.subProvider,
			env: resolved.env,
		});
		sidecarPool.recordTabSelection?.(caller.win, request.tabId, {
			accountId: resolved.accountId,
			backend: resolved.backend,
			modelId: resolved.modelId,
			subProvider: resolved.subProvider,
		});
		return { ok: true, error: null };
	}

	// Same backend, same account, live ready tab: send `set_model` BEFORE mutating Main sidecar
	// options so a rejected/timed-out model switch never leaves Main sidecar state diverged!
	if (!accountChanged && !wasNeedsAccount && sidecar.status === "ready" && sidecar.rpcClient) {
		try {
			const response = await sidecar.rpcClient.command({
				type: "set_model",
				provider: resolved.provider,
				modelId: resolved.modelId,
				subProvider: resolved.subProvider,
			});
			if (!response.success) {
				return { ok: false, error: response.error ?? "Model switch rejected" };
			}
		} catch (err) {
			return { ok: false, error: err instanceof Error ? err.message : String(err) };
		}
		sidecar.applyAccountSelection?.({
			accountId: resolved.accountId,
			backend: resolved.backend,
			model: resolved.modelSpec,
			subProvider: resolved.subProvider,
			env: resolved.env,
			reopen: false,
		});
		sidecarPool.recordTabSelection?.(caller.win, request.tabId, {
			accountId: resolved.accountId,
			backend: resolved.backend,
			modelId: resolved.modelId,
			subProvider: resolved.subProvider,
		});
		return { ok: true, error: null };
	}

	const laneReopened =
		sidecar.applyAccountSelection?.({
			accountId: resolved.accountId,
			backend: resolved.backend,
			model: resolved.modelSpec,
			subProvider: resolved.subProvider,
			env: resolved.env,
		}) ?? false;

	if (laneReopened || accountChanged) {
		sidecarPool.recordTabSelection?.(caller.win, request.tabId, {
			accountId: resolved.accountId,
			backend: resolved.backend,
			modelId: resolved.modelId,
			subProvider: resolved.subProvider,
		});
		return { ok: true, error: null };
	}

	return { ok: false, error: `Tab is not ready (${sidecar.status})` };
}
