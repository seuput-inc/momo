/**
 * Renderer Zustand store for Account-First 1:N registered accounts and
 * per-tab Coordinator account/model selections, with cross-window live sync.
 */

import { create } from "zustand";
import type {
	AccountMutationResponse,
	AccountsAddApiRequest,
	AccountsAddCliCancelResponse,
	AccountsAddCliStartRequest,
	AccountsAddCliStartResponse,
	AccountsAddOmpRequest,
	AccountsCliLoginStatusResponse,
	AccountsListResponse,
	AccountsProbeHostResponse,
	AccountsRemoveResponse,
	AccountsUpdateRequest,
	RegisteredAccount,
} from "../../shared/accounts";
import { withServableModels } from "../../shared/accounts";
import type { AccountModelRef } from "../../shared/orchestration";
import { accountOpsLoader, createRegistrySync, initialRegistry, type RegistryState } from "./account-sync";
import { onSessionRuntimeReleased } from "./session-runtime-context";
import { useTabsStore } from "./tabs";

export interface AccountsStoreState extends RegistryState {
	accounts: RegisteredAccount[];
	/** Per-tab active Coordinator selection (accountId + modelId). */
	selectionByTab: Record<string, AccountModelRef>;
	/** Load registered accounts once (or force refresh). */
	load(force?: boolean, revalidateModels?: boolean): Promise<RegisteredAccount[]>;
	/** Apply a fresh snapshot pushed from main (cross-window sync), pruning selections for disabled/removed accounts. */
	applySnapshot(snapshot: AccountsListResponse): void;
	probeHost(): Promise<AccountsProbeHostResponse | null>;
	addCliStart(request: AccountsAddCliStartRequest): Promise<AccountsAddCliStartResponse>;
	addCliCancel(loginId: string): Promise<AccountsAddCliCancelResponse>;
	cliLoginStatus(loginId: string): Promise<AccountsCliLoginStatusResponse | null>;
	addApi(request: AccountsAddApiRequest): Promise<AccountMutationResponse>;
	addOmp(request: AccountsAddOmpRequest): Promise<AccountMutationResponse>;
	updateAccount(request: AccountsUpdateRequest): Promise<AccountMutationResponse>;
	verifyAccount(id: string): Promise<AccountMutationResponse>;
	removeAccount(id: string): Promise<AccountsRemoveResponse>;
	/** Record the active Coordinator selection for a tab (after IPC `tabs.setSelection` succeeds). */
	recordTabSelection(tabId: string, selection: AccountModelRef): void;
	reset(): void;
}

function accountsApi() {
	return typeof window !== "undefined" ? window.omp?.accounts : undefined;
}

export function hasAccountsApi(): boolean {
	return Boolean(accountsApi());
}

onSessionRuntimeReleased(tabId => {
	const { selectionByTab } = useAccountsStore.getState();
	if (!(tabId in selectionByTab)) return;
	const { [tabId]: _closed, ...open } = selectionByTab;
	useAccountsStore.setState({ selectionByTab: open });
});

function pruneSelectionByTab(
	selectionByTab: Record<string, AccountModelRef>,
	accounts: readonly RegisteredAccount[],
): Record<string, AccountModelRef> {
	// Paired selections share this per-tab map, but only their host can retire their accounts.
	const paired = new Set(
		useTabsStore
			.getState()
			.tabs.filter(tab => tab.device)
			.map(tab => tab.id),
	);
	const enabledIds = new Set(accounts.filter(account => account.enabled).map(account => account.id));
	let changed = false;
	const next: Record<string, AccountModelRef> = {};
	for (const [tabId, ref] of Object.entries(selectionByTab)) {
		if (paired.has(tabId) || enabledIds.has(ref.accountId)) {
			next[tabId] = ref;
		} else {
			changed = true;
		}
	}
	return changed ? next : selectionByTab;
}

const { register: registerAccountOps, run: runOps } = accountOpsLoader();

export { registerAccountOps };

export function createAccountsStore(getApi = accountsApi) {
	return create<AccountsStoreState>((set, get) => {
		const sync = createRegistrySync(
			getApi,
			get,
			set,
			(api, revalidate) => (revalidate ? api.list(true) : api.list()),
			state => state.accounts,
		);
		const ctx = {
			set,
			get,
			getApi,
			pruneSelectionByTab,
			ensureSync: sync.ensureSync,
			getCoreInstanceEpoch: sync.getCoreInstanceEpoch,
			isRetiredCoreInstance: sync.isRetiredCoreInstance,
		};
		const initial = () => ({ ...initialRegistry, accounts: [], selectionByTab: {} });
		// Picker, Run and Settings revalidate the same host's catalog on open. A forced read after
		// a mutation must still go to the core, even when the preceding revalidation has not finished.
		let refreshing: Promise<RegisteredAccount[]> | undefined;
		return {
			...initial(),

			applySnapshot: snapshot =>
				set(state => {
					const meta = sync.accept(state, snapshot);
					if (!meta) return state.loading ? { loading: false } : state;
					// The picker indexes immutable snapshots by identity across opens.
					const accounts = snapshot.accounts.map(withServableModels);
					return {
						...meta,
						accounts: accounts.every((a, i) => a === snapshot.accounts[i]) ? snapshot.accounts : accounts,
						selectionByTab: pruneSelectionByTab(state.selectionByTab, snapshot.accounts),
					};
				}),
			load(force, revalidateModels) {
				if (!force || !revalidateModels) {
					if (force) refreshing = undefined;
					return sync.load(force, revalidateModels);
				}
				if (refreshing && get().loading) return refreshing;
				const request = sync.load(true, true).finally(() => {
					if (refreshing === request) refreshing = undefined;
				});
				refreshing = request;
				return request;
			},

			probeHost: () => runOps(m => m.probeHostAction(getApi())),
			addCliStart: req => runOps(m => m.addCliStartAction(ctx, req)),
			addCliCancel: id => runOps(m => m.addCliCancelAction(id, getApi())),
			cliLoginStatus: id => runOps(m => m.cliLoginStatusAction(id, getApi())),
			addApi: req => runOps(m => m.addApiAction(ctx, req)),
			addOmp: req => runOps(m => m.addOmpAction(ctx, req)),
			updateAccount: req => runOps(m => m.updateAccountAction(ctx, req)),
			verifyAccount: id => runOps(m => m.verifyAccountAction(ctx, id)),
			removeAccount: id => runOps(m => m.removeAccountAction(ctx, id)),

			recordTabSelection: (tabId, selection) => {
				set(state => ({ selectionByTab: { ...state.selectionByTab, [tabId]: selection } }));
			},

			reset: () => {
				refreshing = undefined;
				sync.reset();
				set(initial());
			},
		};
	});
}
export const useAccountsStore = createAccountsStore();
