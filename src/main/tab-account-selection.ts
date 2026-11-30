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
		// R5 P1-4: Strip `<prefix>/` ONLY when `prefix` matches the explicit `subProvider` (or when
		// `subProvider` was omitted). When `subProvider` is e.g. `"openrouter"` and `modelId` is
		// `"anthropic/claude-sonnet-4-6"`, preserve BOTH `subProvider` AND the full `modelId`!
		if (parsedBackend.kind === "omp" && normalizedModelId.includes("/")) {
			const slashIdx = normalizedModelId.indexOf("/");
			const prefix = normalizedModelId.slice(0, slashIdx).trim();
			const rest = normalizedModelId.slice(slashIdx + 1).trim();
			if (prefix && rest && (!subProvider || subProvider.toLowerCase() === prefix.toLowerCase())) {
				normalizedModelId = rest;
				subProvider = subProvider ?? prefix;
			}
		}
		// R5 P2-11: Resolve legacy `@default` to a concrete account model upfront when available.
		if (parsedBackend.kind === "omp" && normalizedModelId === "@default" && deps.resolveAccountSelection) {
			const fallback = deps.resolveAccountSelection({ accountId: request.accountId });
			if (fallback && fallback.modelId !== "@default") {
				normalizedModelId = fallback.modelId;
				subProvider = fallback.subProvider;
			}
		}
		const provider = subProvider ?? (parsedBackend.kind === "omp" ? "omp" : parsedBackend.provider);
		const alreadyPrefixed =
			Boolean(subProvider) && normalizedModelId.toLowerCase().startsWith(`${subProvider?.toLowerCase()}/`);
		const modelSpec =
			parsedBackend.kind === "omp" && subProvider && normalizedModelId !== "@default" && !alreadyPrefixed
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
			modelId: request.modelId === "@default" ? undefined : request.modelId,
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
	const prevAccountId = sidecar.accountId;
	const prevBackend = sidecar.backend;
	const prevModel = sidecar.model;
	const prevSubProvider = sidecar.subProvider ?? null;
	const backendChanged = !ipcBackendsEqual(sidecar.backend, resolved.backend);
	const accountChanged =
		wasNeedsAccount || (sidecar.accountId !== undefined && sidecar.accountId !== resolved.accountId);

	const win = caller.win;
	const rollbackPool = () => {
		if (!sidecarPool.recordTabSelection || !prevAccountId || !prevBackend || !prevModel) return;
		let restoreModelId = prevModel;
		if (
			prevBackend.kind === "omp" &&
			prevSubProvider &&
			restoreModelId.toLowerCase().startsWith(`${prevSubProvider.toLowerCase()}/`)
		) {
			restoreModelId = restoreModelId.slice(prevSubProvider.length + 1);
		}
		sidecarPool.recordTabSelection(win, request.tabId, {
			accountId: prevAccountId,
			backend: prevBackend,
			modelId: restoreModelId,
			subProvider: prevSubProvider,
			rollback: true,
			preserveResumeHandle: true,
		});
	};

	if (backendChanged) {
		// R5 P1-2: Validate & commit Rust pool busy/ownership FIRST via `recordTabSelection` BEFORE
		// restarting Main's sidecar so a rejected switch NEVER tears down a live session!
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
		} else {
			const switched = sidecarPool.setTabBackend(caller.win, request.tabId, resolved.backend);
			if (!switched) {
				return { ok: false, error: "Failed to switch tab backend" };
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

	// R5 P2-11: Refuse unresolved legacy `@default` alias on a live ready tab BEFORE touching pool!
	if (!accountChanged && !wasNeedsAccount && resolved.backend.kind === "omp" && resolved.modelId === "@default") {
		return { ok: false, error: "Cannot select @default alias on a live session; choose a concrete model" };
	}

	// R5 P1-1: Same backend, same account, live ready tab: validate & record pool ownership/idle
	// BEFORE mutating live runtime model via `set_model`, rolling back pool if `set_model` rejects!
	if (!accountChanged && !wasNeedsAccount && sidecar.status === "ready" && sidecar.rpcClient) {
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
		try {
			const response = await sidecar.rpcClient.command({
				type: "set_model",
				provider: resolved.provider,
				modelId: resolved.modelId,
				subProvider: resolved.subProvider,
			});
			if (!response.success) {
				rollbackPool();
				return { ok: false, error: response.error ?? "Model switch rejected" };
			}
		} catch (err) {
			rollbackPool();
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
		return { ok: true, error: null };
	}

	// Verify pool ownership/idle BEFORE reopening lane; roll back pool if sidecar refuses reopen.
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

	rollbackPool();
	return { ok: false, error: `Tab is not ready (${sidecar.status})` };
}
