/**
 * IPC registration for the 12 Account-First multi-account, orchestration, and atomic
 * per-tab selection channels, plus cross-window `accounts:changed` / `orchestration:changed`
 * broadcasts.
 *
 * Rust-merge note: Worker 58-Core implements these same channels directly in
 * `native/momo/crates/core/src/ipc/channels.json` (`Route::Core`). Once merged into the
 * same branch, remove the `registerAccountsIpc(...)` call in `src/main/ipc.ts` so Rust
 * Core is the sole owner (`ipc-policy.test.ts`).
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
import type { OrchestrationUpdateRequest } from "../shared/orchestration";
import type { AccountsStore } from "./accounts-store";
import type { SidecarPool } from "./sidecar-pool";
import type { IpcRegistry } from "./web/ipc-registry";

export interface AccountsIpcDeps {
	accountsStore: AccountsStore;
	sidecarPool: Pick<SidecarPool, "sidecarForTab" | "setTabBackend" | "tabInventory" | "resumeFacts">;
	/** Broadcast a push event to every open desktop window and paired web page. */
	broadcast?: (channel: string, data: unknown) => void;
}

export function registerAccountsIpc(ipc: IpcRegistry, deps: AccountsIpcDeps): void {
	const { accountsStore, sidecarPool, broadcast } = deps;

	const broadcastAccounts = () => {
		broadcast?.(ACCOUNTS_CHANGED, accountsStore.list());
	};
	const broadcastOrchestration = () => {
		broadcast?.(ORCHESTRATION_CHANGED, accountsStore.getOrchestration());
	};

	const isTabRunning = (tabId: string): boolean => {
		if (sidecarPool.tabInventory().some(tab => tab.tabId === tabId && tab.inFlight)) return true;
		if (sidecarPool.resumeFacts().some(fact => fact.tabId === tabId && (fact.running || fact.awaitingUi)))
			return true;
		return false;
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

	ipc.handle(
		TABS_SET_SELECTION,
		async (caller, request: AccountsTabSelectionRequest): Promise<AccountsTabSelectionResponse> => {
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
			const account = accountsStore.getAccount(request.accountId);
			if (!account) return { ok: false, error: "Account not found" };
			if (!account.enabled) return { ok: false, error: "Account is disabled" };

			const sidecar = sidecarPool.sidecarForTab(caller.win, request.tabId);
			if (!sidecar) {
				return { ok: false, error: "Tab not found" };
			}
			if (isTabRunning(request.tabId)) {
				return { ok: false, error: "busy" };
			}

			const resolved = accountsStore.resolveAccountSelection({
				accountId: request.accountId,
				modelId: request.modelId,
				subProvider: request.subProvider ?? null,
			});
			if (!resolved) {
				return { ok: false, error: "Unable to resolve account selection" };
			}

			const backendChanged = !ipcBackendsEqual(sidecar.backend, resolved.backend);
			const accountChanged =
				sidecar.needsAccount === true ||
				(sidecar.accountId !== undefined && sidecar.accountId !== resolved.accountId);

			if (backendChanged) {
				// Stage accountId, model, and isolated env first so `setTabBackend`'s single `switchBackend` boots directly into them.
				sidecar.applyAccountSelection?.({
					accountId: resolved.accountId,
					backend: resolved.backend,
					model: resolved.modelSpec,
					env: resolved.env,
					reopen: false,
				});
				const switched = sidecarPool.setTabBackend(caller.win, request.tabId, resolved.backend);
				if (!switched) {
					return { ok: false, error: "Failed to switch tab backend" };
				}
				if (sidecar.needsAccount) {
					sidecar.applyAccountSelection?.({
						accountId: resolved.accountId,
						backend: resolved.backend,
						model: resolved.modelSpec,
						env: resolved.env,
					});
				}
				return { ok: true, error: null };
			}

			const laneReopened =
				sidecar.applyAccountSelection?.({
					accountId: resolved.accountId,
					backend: resolved.backend,
					model: resolved.modelSpec,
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
		},
	);
}
