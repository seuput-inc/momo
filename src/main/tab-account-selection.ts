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
import { resumeOwnerOf } from "../shared/native-session";
import type { SpeedMode } from "../shared/orchestration";
import type { SidecarPool } from "./sidecar-pool";
import type { ClientWindow } from "./web/client-window";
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
	/** An orchestration role's speed tier (`AccountModelRef.speed`); absent = Standard. */
	speed?: SpeedMode;
	/** An orchestration role's reasoning effort (`AccountModelRef.effort`); absent = the CLI's default. */
	effort?: string;
}

/** Payload forwarded by Rust Core's `tabs.ipcPort.setSelection` (`crates/agent/src/accounts/ipc.rs`). */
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

/** R7/R8 P1-1: Shared per-tab serialization queues + monotonic epochs across manual selection,
 * automatic failover, and remote OMP cross-account `set_model` switches so racing paths NEVER
 * interleave or let a stale failure roll back a newer committed selection. */
const tabSelectionQueues = new Map<string, Promise<unknown>>();
const tabSelectionEpochs = new Map<string, number>();
/** R10 P1-7: Increments ONLY when a selection actually commits (NEVER on rejected `busy`/failed attempts),
 * so a rejected manual click never cancels an in-flight deferred failover for the same account! */
const tabCommittedSelectionVersions = new Map<string, number>();

type HistoryRead = { ok: true; history: Array<{ role: string; content: string }> } | { ok: false; error: string };

/**
 * R14: The one history read every switch path uses (direct `tab:set-backend`, account selection, auto-fallback):
 * every tab state goes through `snapshotHistoryForSwitch`, which reads it or refuses the switch (asleep: woken;
 * starting: awaited; error/exited with a conversation: refused; waiting: what was read when its account went away,
 * R15-11).
 */
export async function readHistoryForSwitch(sidecar: {
	status: string;
	snapshotHistoryForSwitch?: () => Promise<HistoryRead>;
}): Promise<HistoryRead> {
	if (typeof sidecar.snapshotHistoryForSwitch !== "function") {
		return { ok: true, history: [] };
	}
	return sidecar.snapshotHistoryForSwitch();
}

export function currentTabSelectionEpoch(tabId: string): number {
	return tabSelectionEpochs.get(tabId) ?? 0;
}

export function currentCommittedSelectionVersion(tabId: string): number {
	return tabCommittedSelectionVersions.get(tabId) ?? 0;
}

export function bumpCommittedSelectionVersion(tabId: string): number {
	const next = (tabCommittedSelectionVersions.get(tabId) ?? 0) + 1;
	tabCommittedSelectionVersions.set(tabId, next);
	return next;
}

/**
 * Serializes any tab account/model transition (`tabs:set-selection`, automatic failover,
 * remote OMP cross-account `set_model`) onto the single per-tab queue and assigns a fresh
 * monotonic epoch so a late failure from an older transition can NEVER roll back or overwrite
 * a newer selection.
 */
export async function runTabSelectionSerialized<T>(
	tabId: string,
	fn: (epoch: number, isCurrentEpoch: () => boolean) => Promise<T> | T,
): Promise<T> {
	const prev = tabSelectionQueues.get(tabId) ?? Promise.resolve();
	const run = prev
		.catch(() => undefined)
		.then(() => {
			const myEpoch = (tabSelectionEpochs.get(tabId) ?? 0) + 1;
			tabSelectionEpochs.set(tabId, myEpoch);
			return fn(myEpoch, () => tabSelectionEpochs.get(tabId) === myEpoch);
		});
	tabSelectionQueues.set(tabId, run);
	try {
		return await run;
	} finally {
		if (tabSelectionQueues.get(tabId) === run) {
			tabSelectionQueues.delete(tabId);
		}
	}
}

/** R7 P2-12: Normalize OMP model IDs without ever stripping `openrouter/*` raw model IDs (e.g. `openrouter/auto`). */
function normalizeOmpModelId(
	rawModelId: string,
	explicitSubProvider: string | null,
): { modelId: string; subProvider: string | null; modelSpec: string } {
	let modelId = rawModelId.trim();
	let subProvider = explicitSubProvider;
	if (modelId.includes("/")) {
		const slashIdx = modelId.indexOf("/");
		const prefix = modelId.slice(0, slashIdx).trim();
		const rest = modelId.slice(slashIdx + 1).trim();
		const lowerPrefix = prefix.toLowerCase();
		const isOpenRouterPrefix = lowerPrefix === "openrouter" || lowerPrefix === "open_router";
		if (prefix && rest) {
			if (isOpenRouterPrefix) {
				// Preserve `openrouter/auto` (and `openrouter/free`, etc.) intact as the raw modelId.
				subProvider = subProvider ?? prefix;
			} else if (!subProvider || subProvider.toLowerCase() === lowerPrefix) {
				modelId = rest;
				subProvider = subProvider ?? prefix;
			}
		}
	}
	const alreadyPrefixed = Boolean(subProvider) && modelId.toLowerCase().startsWith(`${subProvider?.toLowerCase()}/`);
	const modelSpec = subProvider && modelId !== "@default" && !alreadyPrefixed ? `${subProvider}/${modelId}` : modelId;
	return { modelId, subProvider, modelSpec };
}

/**
 * Applies a Rust-validated `(tabId, accountId, backend, modelId, subProvider, isolatedEnv)`
 * selection onto the target window's tab in `SidecarPool`, enforcing window ownership,
 * per-tab serialization, and active-turn busy guards before mutating the sidecar.
 */
export async function applyTabAccountSelection(
	caller: Pick<IpcCaller, "win">,
	request: TabPortSelectionPayload | undefined,
	deps: {
		sidecarPool: TabSelectionPool;
		expectedBinding?: { accountId: string; version: number };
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
	return runTabSelectionSerialized(request.tabId, (_epoch, isCurrentEpoch) =>
		deps.expectedBinding &&
		(deps.expectedBinding.version !== currentCommittedSelectionVersion(request.tabId) ||
			!caller.win ||
			deps.sidecarPool.sidecarForTab(caller.win, request.tabId)?.accountId !== deps.expectedBinding.accountId)
			? { ok: false, error: "selection_changed" }
			: applyTabAccountSelectionInner(caller, request, deps, isCurrentEpoch),
	);
}

async function applyTabAccountSelectionInner(
	caller: Pick<IpcCaller, "win">,
	request: TabPortSelectionPayload,
	deps: {
		sidecarPool: TabSelectionPool;
		resolveAccountSelection?: (ref: {
			accountId: string;
			modelId?: string;
			subProvider?: string | null;
		}) => ResolvedAccountSelection | undefined;
	},
	isCurrentEpoch: () => boolean,
): Promise<AccountsTabSelectionResponse> {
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
		let modelSpec = normalizedModelId;
		if (parsedBackend.kind === "omp") {
			const norm = normalizeOmpModelId(normalizedModelId, subProvider);
			normalizedModelId = norm.modelId;
			subProvider = norm.subProvider;
			modelSpec = norm.modelSpec;
		}
		// R5 P2-11: Resolve legacy `@default` to a concrete account model upfront when available.
		if (parsedBackend.kind === "omp" && normalizedModelId === "@default" && deps.resolveAccountSelection) {
			const fallback = deps.resolveAccountSelection({ accountId: request.accountId });
			if (fallback && fallback.modelId !== "@default") {
				const norm = normalizeOmpModelId(fallback.modelId, fallback.subProvider);
				normalizedModelId = norm.modelId;
				subProvider = norm.subProvider;
				modelSpec = norm.modelSpec;
			}
		}
		const provider = subProvider ?? (parsedBackend.kind === "omp" ? "omp" : parsedBackend.provider);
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
		if (resolved && resolved.backend.kind === "omp") {
			const norm = normalizeOmpModelId(resolved.modelId, resolved.subProvider);
			resolved = {
				...resolved,
				modelId: norm.modelId,
				subProvider: norm.subProvider,
				provider: norm.subProvider ?? resolved.provider,
				modelSpec: norm.modelSpec,
			};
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
		// R7/R8 P1-1 & R10 P1-5: Never roll back if a newer selection epoch has already started/committed!
		// When the tab previously had NO account/model (`wasNeedsAccount` or empty initial state),
		// explicitly roll back to the empty/unset state instead of leaving the failed target account in pool!
		if (!isCurrentEpoch()) return;
		if (!sidecarPool.recordTabSelection) return;
		// R11 P1-6: Same condition as `rollbackSidecar`: a previous account without an explicit model rolls back to
		// that account (no model) in the pool too, never to the empty state while the sidecar returns to it.
		if (prevAccountId && prevBackend) {
			const restoreModelId = !prevModel
				? null
				: prevBackend.kind === "omp"
					? normalizeOmpModelId(prevModel, prevSubProvider).modelId
					: prevModel;
			sidecarPool.recordTabSelection(win, request.tabId, {
				accountId: prevAccountId,
				backend: prevBackend,
				modelId: restoreModelId,
				subProvider: prevSubProvider,
				rollback: true,
				preserveResumeHandle: true,
			});
		} else {
			sidecarPool.recordTabSelection(win, request.tabId, {
				accountId: null,
				backend: prevBackend ?? null,
				modelId: null,
				subProvider: null,
				rollback: true,
			});
		}
	};
	const rollbackSidecar = (history: Array<{ role: string; content: string }>) => {
		if (!isCurrentEpoch()) return;
		if (prevAccountId && prevBackend) {
			sidecar.applyAccountSelection?.({
				accountId: prevAccountId,
				backend: prevBackend,
				model: prevModel ?? null,
				subProvider: prevSubProvider,
				...(history.length > 0 ? { initialHistory: history } : {}),
			});
		} else {
			sidecar.invalidateAccount?.(resolved.accountId);
		}
	};

	// R10 P1-3: Never proceed with a reopening switch if snapshotting the live transcript fails or times out!
	const maybeSnapshotHistory = async (): Promise<
		{ ok: true; history: Array<{ role: string; content: string }> } | { ok: false; error: string }
	> => {
		const snap = await readHistoryForSwitch(sidecar);
		if (!isCurrentEpoch()) return { ok: false, error: "Tab selection superseded" };
		return snap;
	};

	if (backendChanged) {
		const snap = await maybeSnapshotHistory();
		if (!snap.ok) {
			return { ok: false, error: snap.error };
		}
		const initialHistory = snap.history;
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
		const laneReopened =
			sidecar.applyAccountSelection?.({
				accountId: resolved.accountId,
				backend: resolved.backend,
				model: resolved.modelSpec,
				subProvider: resolved.subProvider,
				env: resolved.env,
				...(initialHistory.length > 0 ? { initialHistory } : {}),
			}) ?? false;
		if (!laneReopened) {
			rollbackPool();
			return { ok: false, error: "Sidecar rejected backend switch" };
		}
		// R9 P1-3 & R10 P1-4: Wait for the replacement lane to settle into `ready` before reporting `{ ok: true }`;
		// roll back pool + sidecar if the replacement lane fails to launch!
		if (typeof sidecar.waitForSwitchSettlement === "function") {
			const settled = await sidecar.waitForSwitchSettlement();
			if (!settled.ok) {
				rollbackPool();
				rollbackSidecar(initialHistory);
				return { ok: false, error: settled.error ?? "Replacement runtime failed to start" };
			}
		}
		bumpCommittedSelectionVersion(request.tabId);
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
		bumpCommittedSelectionVersion(request.tabId);
		return { ok: true, error: null };
	}

	// R16 B4: A Direct API tab no account is bound to (saved before accounts existed, or its account went away) resumes
	// its own journal under the account picked for it, as a same-backend Direct API account change does: nothing to hand
	// over, nothing to read. A held tab whose handle records its owner (`metadata.accountId`) resumes its own thread or
	// journal only on that account; another account is handed the owner's conversation instead.
	const heldOwner = prevAccountId ? undefined : resumeOwnerOf(sidecar.resumeHandle);
	const resumesOwnSession =
		heldOwner !== undefined
			? heldOwner === resolved.accountId
			: !prevAccountId && resolved.backend.kind === "direct_api";
	const snap = resumesOwnSession ? { ok: true as const, history: [] } : await maybeSnapshotHistory();
	if (!snap.ok) {
		return { ok: false, error: snap.error };
	}
	const initialHistory = snap.history;
	if (resumesOwnSession) sidecar.setPendingInitialHistory?.([]);

	// Verify pool ownership/idle BEFORE reopening lane; roll back pool if sidecar refuses reopen.
	if (sidecarPool.recordTabSelection) {
		const recorded = sidecarPool.recordTabSelection(caller.win, request.tabId, {
			accountId: resolved.accountId,
			backend: resolved.backend,
			modelId: resolved.modelId,
			subProvider: resolved.subProvider,
			...(resumesOwnSession ? { preserveResumeHandle: true } : {}),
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
			...(resumesOwnSession ? { preserveSession: true } : {}),
			...(initialHistory.length > 0 ? { initialHistory } : {}),
		}) ?? false;

	// R10 P1-4: NEVER return success when `applyAccountSelection` returned `false` (even when `accountChanged` is true)!
	if (laneReopened) {
		if (typeof sidecar.waitForSwitchSettlement === "function") {
			const settled = await sidecar.waitForSwitchSettlement();
			if (!settled.ok) {
				rollbackPool();
				rollbackSidecar(initialHistory);
				return { ok: false, error: settled.error ?? "Replacement runtime failed to start" };
			}
		}
		bumpCommittedSelectionVersion(request.tabId);
		return { ok: true, error: null };
	}

	rollbackPool();
	return { ok: false, error: `Tab is not ready (${sidecar.status})` };
}

/**
 * `tab:set-backend`: serialized with every selection, snapshots history (aborting on error), awaits the replacement
 * lane, and rolls back pool + sidecar to the same previous state on launch failure (R10 P1-3/P1-4, R11 P1-6).
 * A no-op switch commits nothing and leaves nothing staged (R11 P2-9).
 */
export function applyTabBackend(
	win: ClientWindow,
	tabId: string,
	backend: IpcAgentBackendId,
	sidecarPool: Pick<SidecarPool, "sidecarForTab" | "setTabBackend" | "recordTabSelection">,
): Promise<boolean> {
	return runTabSelectionSerialized(tabId, async (_epoch, isCurrentEpoch) => {
		const sidecar = sidecarPool.sidecarForTab(win, tabId);
		if (!sidecar) return false;
		const prevAccountId = sidecar.accountId;
		const prevBackend = sidecar.backend;
		const prevModel = sidecar.model;
		const prevSubProvider = sidecar.subProvider ?? null;
		let initialHistory: Array<{ role: string; content: string }> = [];
		// R12 P1-5: As in `applyTabAccountSelection`, an asleep tab is woken and read (the snapshot wakes it), or the
		// switch is refused: its session is never switched away unread.
		const snap = await readHistoryForSwitch(sidecar);
		if (!snap.ok || !isCurrentEpoch()) return false;
		initialHistory = snap.history;
		if (initialHistory.length > 0) {
			sidecar.setPendingInitialHistory?.(initialHistory);
		}
		let switched: boolean | "unchanged";
		try {
			switched = sidecarPool.setTabBackend(win, tabId, backend);
		} catch (error) {
			// R12 P2-6: A refusal thrown by the pool (e.g. `no_account_for_backend`) leaves nothing staged either.
			sidecar.setPendingInitialHistory?.([]);
			throw error;
		}
		if (switched !== true) {
			sidecar.setPendingInitialHistory?.([]);
			return switched === "unchanged";
		}
		if (typeof sidecar.waitForSwitchSettlement === "function") {
			const settled = await sidecar.waitForSwitchSettlement();
			if (!settled.ok) {
				if (isCurrentEpoch()) {
					if (prevAccountId && prevBackend) {
						sidecarPool.recordTabSelection(win, tabId, {
							accountId: prevAccountId,
							backend: prevBackend,
							modelId: prevModel ?? null,
							subProvider: prevSubProvider,
							rollback: true,
							preserveResumeHandle: true,
						});
						sidecar.applyAccountSelection?.({
							accountId: prevAccountId,
							backend: prevBackend,
							model: prevModel ?? null,
							subProvider: prevSubProvider,
							...(initialHistory.length > 0 ? { initialHistory } : {}),
						});
					} else {
						sidecarPool.recordTabSelection(win, tabId, {
							accountId: null,
							backend: prevBackend ?? null,
							modelId: null,
							subProvider: null,
							rollback: true,
						});
						if (sidecar.accountId) sidecar.invalidateAccount?.(sidecar.accountId);
					}
				}
				return false;
			}
		}
		bumpCommittedSelectionVersion(tabId);
		return true;
	});
}
