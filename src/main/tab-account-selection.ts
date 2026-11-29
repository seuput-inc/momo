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
		let subProvider = rawSub && !isOpenRouterSelf ? rawSub : null;
		let normalizedModelId = request.modelId.trim();
		// Item 3: Strip leading `<provider>/` prefix for OMP catalog model IDs so stock `set_model`
		// always receives raw model ID + separate provider/subProvider.
		if (parsedBackend.kind === "omp" && normalizedModelId.includes("/")) {
			const slashIdx = normalizedModelId.indexOf("/");
			const prefix = normalizedModelId.slice(0, slashIdx).trim();
			const rest = normalizedModelId.slice(slashIdx + 1).trim();
			if (prefix && rest && (!subProvider || subProvider.toLowerCase() === prefix.toLowerCase())) {
				normalizedModelId = rest;
				subProvider = subProvider ?? prefix;
			}
		}
		const provider = subProvider ?? (parsedBackend.kind === "omp" ? "omp" : parsedBackend.provider);
		const modelSpec =
			parsedBackend.kind === "omp" &&
			subProvider &&
			normalizedModelId !== "@default" &&
			!normalizedModelId.includes("/")
				? `${subProvider}/${normalizedModelId}`
				: normalizedModelId;
		resolved = {
			accountId: request.accountId,
			backend: parsedBackend,
			modelId: normalizedModelId,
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
		if (resolved && resolved.backend.kind === "omp" && resolved.modelId.includes("/")) {
			const slashIdx = resolved.modelId.indexOf("/");
			const prefix = resolved.modelId.slice(0, slashIdx).trim();
			const rest = resolved.modelId.slice(slashIdx + 1).trim();
			if (prefix && rest && (!resolved.subProvider || resolved.subProvider.toLowerCase() === prefix.toLowerCase())) {
				const subProvider = resolved.subProvider ?? prefix;
				resolved = {
					...resolved,
					modelId: rest,
					subProvider,
					provider: subProvider,
					modelSpec: `${subProvider}/${rest}`,
				};
			}
		}
	}

	if (!resolved) {
		return { ok: false, error: "Account not found" };
	}

	const wasNeedsAccount = sidecar.needsAccount === true;
	const prevBackend = sidecar.backend;
	const prevModel = sidecar.model;
	const prevSubProvider = sidecar.subProvider ?? null;
	const backendChanged = !ipcBackendsEqual(sidecar.backend, resolved.backend);
	const accountChanged =
		wasNeedsAccount || (sidecar.accountId !== undefined && sidecar.accountId !== resolved.accountId);

	if (backendChanged) {
		// Never mutate sidecar account/model/env before the pool accepts both the backend switch AND selection record.
		const switched = sidecarPool.setTabBackend(caller.win, request.tabId, resolved.backend);
		if (!switched) {
			return { ok: false, error: "Failed to switch tab backend" };
		}
		if (sidecarPool.recordTabSelection) {
			const recorded = sidecarPool.recordTabSelection(caller.win, request.tabId, {
				accountId: resolved.accountId,
				backend: resolved.backend,
				modelId: resolved.modelId,
				subProvider: resolved.subProvider,
			});
			if (!recorded) {
				if (prevBackend) sidecarPool.setTabBackend(caller.win, request.tabId, prevBackend);
				return { ok: false, error: "Tab selection rejected by pool" };
			}
		}
		sidecar.applyAccountSelection?.({
			accountId: resolved.accountId,
			backend: resolved.backend,
			model: resolved.modelSpec,
			subProvider: resolved.subProvider,
			env: resolved.env,
		});
		return { ok: true, error: null };
	}

	// Same backend, same account, live ready tab: send `set_model` BEFORE mutating Main sidecar
	// options, AND verify pool recording succeeds before mutating Main or returning `{ ok: true }`!
	// Note: OMP `@default` is a launch alias, not a raw stock `set_model` ID, so fall through to lane reopen for `@default`.
	const canLiveSetModel =
		!accountChanged &&
		!wasNeedsAccount &&
		sidecar.status === "ready" &&
		Boolean(sidecar.rpcClient) &&
		!(resolved.backend.kind === "omp" && resolved.modelId === "@default");
	if (canLiveSetModel && sidecar.rpcClient) {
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
		if (sidecarPool.recordTabSelection) {
			const recorded = sidecarPool.recordTabSelection(caller.win, request.tabId, {
				accountId: resolved.accountId,
				backend: resolved.backend,
				modelId: resolved.modelId,
				subProvider: resolved.subProvider,
			});
			if (!recorded) {
				// Best-effort restore live model on the sidecar so live session & Main stay aligned!
				if (prevModel) {
					let restoreModel = prevModel;
					let restoreProvider =
						prevSubProvider ?? (resolved.backend.kind === "omp" ? "omp" : resolved.backend.provider);
					if (resolved.backend.kind === "omp" && prevModel.includes("/")) {
						const idx = prevModel.indexOf("/");
						restoreProvider = prevModel.slice(0, idx);
						restoreModel = prevModel.slice(idx + 1);
					}
					await sidecar.rpcClient
						.command({
							type: "set_model",
							provider: restoreProvider,
							modelId: restoreModel,
							subProvider: prevSubProvider,
						})
						.catch(() => undefined);
				}
				return { ok: false, error: "Tab selection rejected by pool" };
			}
		}
		sidecar.applyAccountSelection?.({
			accountId: resolved.accountId,
			backend: resolved.backend,
			model: resolved.modelSpec,
			subProvider: resolved.subProvider,
			env: resolved.env,
			reopen: false,
		});
		return { ok: true, error: null };
	}

	if (sidecarPool.recordTabSelection) {
		const recorded = sidecarPool.recordTabSelection(caller.win, request.tabId, {
			accountId: resolved.accountId,
			backend: resolved.backend,
			modelId: resolved.modelId,
			subProvider: resolved.subProvider,
		});
		if (!recorded) {
			return { ok: false, error: "Tab selection rejected by pool" };
		}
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
		return { ok: true, error: null };
	}

	return { ok: false, error: `Tab is not ready (${sidecar.status})` };
}
