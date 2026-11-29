/**
 * IPC registration for the 12 Account-First multi-account, orchestration, and atomic
 * per-tab selection channels, plus cross-window `accounts:changed` / `orchestration:changed`
 * broadcasts and the shared `applyTabAccountSelection` handler used by both `TABS_SET_SELECTION`
 * and Rust Core's `tabs.ipcPort.setSelection` (`crates/core/src/ipc/tabs.rs`).
 *
 * Rust-merge note: Worker 58-Core implements these same 12 channels directly in
 * `native/momo/crates/core/src/ipc/channels.json` (`Route::Core`). Once merged into the
 * same branch, remove the `registerAccountsIpc(...)` call in `src/main/ipc.ts` while
 * keeping `applyTabAccountSelection` wired into `tabs.ipcPort.setSelection`.
 */

import {
	ACCOUNTS_ADD_API,
	ACCOUNTS_ADD_CLI_CANCEL,
	ACCOUNTS_ADD_CLI_START,
	ACCOUNTS_ADD_OMP,
	ACCOUNTS_CHANGED,
	ACCOUNTS_LIST,
	ACCOUNTS_PROBE_HOST,
	ACCOUNTS_REMOVE,
	ACCOUNTS_UPDATE,
	ACCOUNTS_VERIFY,
	ipcBackendsEqual,
	ORCHESTRATION_CHANGED,
	ORCHESTRATION_GET,
	ORCHESTRATION_UPDATE,
	TABS_SET_SELECTION,
} from "../shared/account-channels";
import type {
	AccountsAddApiRequest,
	AccountsAddCliCancelRequest,
	AccountsAddCliStartRequest,
	AccountsAddOmpRequest,
	AccountsRemoveRequest,
	AccountsTabSelectionRequest,
	AccountsTabSelectionResponse,
	AccountsUpdateRequest,
	AccountsVerifyRequest,
} from "../shared/accounts";
import { parseIpcAgentBackendId } from "../shared/agent-backend-channels";
import type { IpcAgentBackendId } from "../shared/ipc-types";
import type { OrchestrationUpdateRequest } from "../shared/orchestration";
import type { AccountsStore, ResolvedAccountSelection } from "./accounts-store";
import type { SidecarPool } from "./sidecar-pool";
import type { IpcCaller, IpcRegistry } from "./web/ipc-registry";

export type TabSelectionPool = Pick<SidecarPool, "sidecarForTab" | "setTabBackend" | "tabInventory" | "resumeFacts">;

/** Payload accepted by both `TABS_SET_SELECTION` and Rust Core's `tabs.ipcPort.setSelection`. */
export interface TabPortSelectionPayload extends AccountsTabSelectionRequest {
	/** Supplied by Rust Core `forward_set_selection` so Main works even after `accountsStore` is removed. */
	backend?: IpcAgentBackendId;
	isolatedEnv?: Record<string, string>;
}

export interface AccountsIpcDeps {
	accountsStore: AccountsStore;
	sidecarPool: TabSelectionPool;
	/** Broadcast a push event to every authorized open desktop window and paired web page. */
	broadcast?: (channel: string, data: unknown) => void;
}

function isTabRunning(sidecarPool: TabSelectionPool, tabId: string): boolean {
	if (sidecarPool.tabInventory().some(tab => tab.tabId === tabId && tab.inFlight)) return true;
	if (sidecarPool.resumeFacts().some(fact => fact.tabId === tabId && (fact.running || fact.awaitingUi))) return true;
	return false;
}

/**
 * Shared atomic per-tab selection handler called by both `TABS_SET_SELECTION` (temporary Main shim)
 * and `tabs.ipcPort.setSelection` (`crates/core/src/ipc/tabs.rs:forward_set_selection`).
 */
export async function applyTabAccountSelection(
	caller: Pick<IpcCaller, "win">,
	request: TabPortSelectionPayload | undefined,
	deps: {
		sidecarPool: TabSelectionPool;
		accountsStore?: Pick<AccountsStore, "getAccount" | "resolveAccountSelection">;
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

	let resolved: ResolvedAccountSelection | undefined;
	if (deps.accountsStore) {
		const account = deps.accountsStore.getAccount(request.accountId);
		if (account) {
			if (!account.enabled) return { ok: false, error: "Account is disabled" };
			resolved = deps.accountsStore.resolveAccountSelection({
				accountId: request.accountId,
				modelId: request.modelId,
				subProvider: request.subProvider ?? null,
			});
		} else if (!request.backend) {
			return { ok: false, error: "Account not found" };
		}
	}
	if (!resolved) {
		const parsedBackend = parseIpcAgentBackendId(request.backend);
		if (!parsedBackend) {
			return { ok: false, error: "Account not found" };
		}
		const subProvider = request.subProvider ?? null;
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
			env: request.isolatedEnv ? { ...request.isolatedEnv } : { MOMO_ACCOUNT_ID: request.accountId },
		};
	}

	const { sidecarPool } = deps;
	const sidecar = sidecarPool.sidecarForTab(caller.win, request.tabId);
	if (!sidecar) {
		return { ok: false, error: "Tab not found" };
	}
	if (isTabRunning(sidecarPool, request.tabId)) {
		return { ok: false, error: "busy" };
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
		return { ok: true, error: null };
	}

	if (sidecar.status !== "ready" || !sidecar.rpcClient) {
		return { ok: false, error: `Tab is not ready (${sidecar.status})` };
	}

	try {
		const response = await sidecar.rpcClient.command({
			type: "set_model",
			provider: resolved.provider,
			modelId: resolved.modelId,
		});
		if (!response.success) {
			return { ok: false, error: response.error ?? "Model switch rejected" };
		}
	} catch (err) {
		return { ok: false, error: err instanceof Error ? err.message : String(err) };
	}
	return { ok: true, error: null };
}

export function registerAccountsIpc(ipc: IpcRegistry, deps: AccountsIpcDeps): void {
	const { accountsStore, sidecarPool, broadcast } = deps;

	const broadcastAccounts = () => {
		broadcast?.(ACCOUNTS_CHANGED, accountsStore.list());
	};
	const broadcastOrchestration = () => {
		broadcast?.(ORCHESTRATION_CHANGED, accountsStore.getOrchestration());
	};

	ipc.handle(ACCOUNTS_LIST, () => accountsStore.list());

	ipc.handle(ACCOUNTS_PROBE_HOST, () => accountsStore.probeHost());

	ipc.handle(ACCOUNTS_ADD_CLI_START, async (_caller, request: AccountsAddCliStartRequest) => {
		const prevOrchRev = accountsStore.getOrchestration().revision;
		const res = await accountsStore.addCliStart(request);
		if (res.account) {
			broadcastAccounts();
			if (accountsStore.getOrchestration().revision !== prevOrchRev) broadcastOrchestration();
		}
		return res;
	});

	ipc.handle(ACCOUNTS_ADD_CLI_CANCEL, (_caller, request: AccountsAddCliCancelRequest) =>
		accountsStore.addCliCancel(request?.loginId ?? ""),
	);

	ipc.handle(ACCOUNTS_ADD_API, (_caller, request: AccountsAddApiRequest) => {
		const prevOrchRev = accountsStore.getOrchestration().revision;
		const res = accountsStore.addApi(request);
		if (res.ok) {
			broadcastAccounts();
			if (accountsStore.getOrchestration().revision !== prevOrchRev) broadcastOrchestration();
		}
		return res;
	});

	ipc.handle(ACCOUNTS_ADD_OMP, (_caller, request: AccountsAddOmpRequest) => {
		const prevOrchRev = accountsStore.getOrchestration().revision;
		const res = accountsStore.addOmp(request);
		if (res.ok) {
			broadcastAccounts();
			if (accountsStore.getOrchestration().revision !== prevOrchRev) broadcastOrchestration();
		}
		return res;
	});

	ipc.handle(ACCOUNTS_UPDATE, (_caller, request: AccountsUpdateRequest) => {
		const prevOrchRev = accountsStore.getOrchestration().revision;
		const res = accountsStore.update(request);
		if (res.ok) {
			broadcastAccounts();
			if (accountsStore.getOrchestration().revision !== prevOrchRev) broadcastOrchestration();
		}
		return res;
	});

	ipc.handle(ACCOUNTS_VERIFY, async (_caller, request: AccountsVerifyRequest) => {
		const res = await accountsStore.verify(request?.id ?? "");
		if (res.ok) broadcastAccounts();
		return res;
	});

	ipc.handle(ACCOUNTS_REMOVE, (_caller, request: AccountsRemoveRequest) => {
		const res = accountsStore.remove(request?.id ?? "");
		if (res.ok) {
			broadcastAccounts();
			broadcastOrchestration();
		}
		return res;
	});

	ipc.handle(ORCHESTRATION_GET, () => accountsStore.getOrchestration());

	ipc.handle(ORCHESTRATION_UPDATE, (_caller, request: OrchestrationUpdateRequest) => {
		const res = accountsStore.updateOrchestration(request.config);
		if (res.ok) broadcastOrchestration();
		return res;
	});

	ipc.handle(TABS_SET_SELECTION, (caller, request: AccountsTabSelectionRequest) =>
		applyTabAccountSelection(caller, request, { accountsStore, sidecarPool }),
	);
}
