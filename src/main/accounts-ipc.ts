/**
 * IPC registration for the 12 Account-First multi-account, orchestration, and atomic
 * per-tab selection channels.
 *
 * Rust-merge note: Worker 58-Core implements these same 12 channels directly in
 * `native/momo/crates/core/src/ipc/channels.json` (`Route::Core`). Once merged into the
 * same branch, remove the `registerAccountsIpc(...)` call in `src/main/ipc.ts` so Rust
 * Core is the sole owner (`ipc-policy.test.ts`).
 */

import {
	ACCOUNTS_ADD_API,
	ACCOUNTS_ADD_CLI_CANCEL,
	ACCOUNTS_ADD_CLI_START,
	ACCOUNTS_ADD_OMP,
	ACCOUNTS_LIST,
	ACCOUNTS_PROBE_HOST,
	ACCOUNTS_REMOVE,
	ACCOUNTS_UPDATE,
	ACCOUNTS_VERIFY,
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
	sidecarPool: Pick<SidecarPool, "sidecarForTab" | "setTabBackend">;
}

export function registerAccountsIpc(ipc: IpcRegistry, deps: AccountsIpcDeps): void {
	const { accountsStore, sidecarPool } = deps;

	ipc.handle(ACCOUNTS_LIST, () => accountsStore.list());

	ipc.handle(ACCOUNTS_PROBE_HOST, () => accountsStore.probeHost());

	ipc.handle(ACCOUNTS_ADD_CLI_START, (_caller, request: AccountsAddCliStartRequest) =>
		accountsStore.addCliStart(request),
	);

	ipc.handle(ACCOUNTS_ADD_CLI_CANCEL, (_caller, request: AccountsAddCliCancelRequest) =>
		accountsStore.addCliCancel(request?.loginId ?? ""),
	);

	ipc.handle(ACCOUNTS_ADD_API, (_caller, request: AccountsAddApiRequest) => accountsStore.addApi(request));

	ipc.handle(ACCOUNTS_ADD_OMP, (_caller, request: AccountsAddOmpRequest) => accountsStore.addOmp(request));

	ipc.handle(ACCOUNTS_UPDATE, (_caller, request: AccountsUpdateRequest) => accountsStore.update(request));

	ipc.handle(ACCOUNTS_VERIFY, (_caller, request: AccountsVerifyRequest) => accountsStore.verify(request?.id ?? ""));

	ipc.handle(ACCOUNTS_REMOVE, (_caller, request: AccountsRemoveRequest) => accountsStore.remove(request?.id ?? ""));

	ipc.handle(ORCHESTRATION_GET, () => accountsStore.getOrchestration());

	ipc.handle(ORCHESTRATION_UPDATE, (_caller, request: OrchestrationUpdateRequest) =>
		accountsStore.updateOrchestration(request.config),
	);

	ipc.handle(
		TABS_SET_SELECTION,
		async (caller, request: AccountsTabSelectionRequest): Promise<AccountsTabSelectionResponse> => {
			if (!request || typeof request.tabId !== "string" || typeof request.accountId !== "string") {
				return { ok: false, error: "Invalid tab selection request" };
			}
			const account = accountsStore.getAccount(request.accountId);
			if (!account) return { ok: false, error: "Account not found" };
			if (!account.enabled) return { ok: false, error: "Account is disabled" };

			const sidecar = caller.win ? sidecarPool.sidecarForTab(caller.win, request.tabId) : null;
			if (sidecar && "isStreaming" in sidecar && (sidecar as { isStreaming?: boolean }).isStreaming) {
				return { ok: false, error: "busy" };
			}
			if (caller.win) {
				sidecarPool.setTabBackend(caller.win, request.tabId, account.backend);
			}
			const targetProvider =
				request.subProvider ??
				account.cachedModels.find(model => model.id === request.modelId)?.provider ??
				(account.backend.kind === "omp" ? "omp" : account.backend.provider);
			if (sidecar?.status === "ready" && sidecar.rpcClient) {
				try {
					const response = await sidecar.rpcClient.command({
						type: "set_model",
						provider: targetProvider,
						modelId: request.modelId,
					});
					if (!response.success) {
						return { ok: false, error: response.error ?? "Model switch rejected" };
					}
				} catch (err) {
					return { ok: false, error: err instanceof Error ? err.message : String(err) };
				}
			}
			return { ok: true, error: null };
		},
	);
}
