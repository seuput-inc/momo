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
import type { AccountModelRef } from "../../shared/orchestration";

export interface AccountsStoreState {
	accounts: RegisteredAccount[];
	revision: number;
	coreInstanceId: string | null;
	loaded: boolean;
	loading: boolean;
	error: string | null;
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

function pruneSelectionByTab(
	selectionByTab: Record<string, AccountModelRef>,
	accounts: readonly RegisteredAccount[],
): Record<string, AccountModelRef> {
	const enabledIds = new Set(accounts.filter(account => account.enabled).map(account => account.id));
	let changed = false;
	const next: Record<string, AccountModelRef> = {};
	for (const [tabId, ref] of Object.entries(selectionByTab)) {
		if (enabledIds.has(ref.accountId)) {
			next[tabId] = ref;
		} else {
			changed = true;
		}
	}
	return changed ? next : selectionByTab;
}

type AccountOpsModule = typeof import("./account-ops");
let loadedOps: AccountOpsModule | null = null;
export function registerAccountOps(ops: AccountOpsModule): void {
	loadedOps = ops;
}
const runOps = <T>(fn: (m: AccountOpsModule) => Promise<T>): Promise<T> =>
	loadedOps
		? fn(loadedOps)
		: import("./account-ops").then(m => {
				loadedOps = m;
				return fn(m);
			});

export function createAccountsStore(getApi = accountsApi) {
	let boundOnChanged: NonNullable<ReturnType<typeof accountsApi>>["onChanged"] | undefined;
	let unsubscribeAccountsSync: (() => void) | null = null;
	const retiredCoreInstances = new Set<string>();
	let coreInstanceEpoch = 0;

	function ensureAccountsSync(): void {
		const onChanged = getApi()?.onChanged;
		if (!onChanged) return;
		if (boundOnChanged === onChanged && unsubscribeAccountsSync) return;
		unsubscribeAccountsSync?.();
		boundOnChanged = onChanged;
		unsubscribeAccountsSync = onChanged(snapshot => {
			store.getState().applySnapshot(snapshot);
		});
	}

	const store = create<AccountsStoreState>((set, get) => {
		const ctx = () => ({
			set,
			get,
			ensureSync: ensureAccountsSync,
			pruneSelectionByTab,
			getCoreInstanceEpoch: () => coreInstanceEpoch,
			getApi,
			isRetiredCoreInstance: (id: string | null | undefined) => Boolean(id && retiredCoreInstances.has(id)),
		});
		return {
			accounts: [],
			revision: 0,
			coreInstanceId: null,
			loaded: false,
			loading: false,
			error: null,
			selectionByTab: {},

			applySnapshot: snapshot => {
				set(state => {
					const nextInstance = snapshot.coreInstanceId ?? null;
					// R9 P2-12: Reject any delayed snapshot/response carrying a `coreInstanceId` that
					// was already superseded by a newer Core restart (prevents old `rev 9` from
					// clobbering new-instance `rev 0`).
					if (nextInstance && retiredCoreInstances.has(nextInstance)) {
						return state.loading ? { loading: false } : state;
					}
					// R8 P2-13: A changed `coreInstanceId` signals a genuine Core restart whose revision
					// reset to 0 — bypass the monotonic floor and accept the fresh snapshot immediately!
					const restarted = Boolean(nextInstance && state.coreInstanceId && nextInstance !== state.coreInstanceId);
					if (restarted && state.coreInstanceId) {
						retiredCoreInstances.add(state.coreInstanceId);
						coreInstanceEpoch += 1;
					}
					if (state.loaded && !restarted && snapshot.revision < state.revision) {
						return state.loading ? { loading: false } : state;
					}
					return {
						accounts: snapshot.accounts,
						revision: snapshot.revision,
						coreInstanceId: nextInstance ?? state.coreInstanceId,
						loaded: true,
						loading: false,
						error: null,
						selectionByTab: pruneSelectionByTab(state.selectionByTab, snapshot.accounts),
					};
				});
			},

			load: async (force = false, revalidateModels = false) => {
				const api = getApi();
				if (!api) {
					set({ loaded: true, loading: false });
					return get().accounts;
				}
				ensureAccountsSync();
				if (get().loaded && !force && !get().error) return get().accounts;
				const revAtStart = get().revision;
				const instanceAtStart = get().coreInstanceId;
				const instanceEpochAtStart = coreInstanceEpoch;
				set({ loading: true, error: null });
				try {
					const result = revalidateModels ? await api.list(true) : await api.list();
					const current = get();
					const resInstance = result.coreInstanceId ?? null;
					if (resInstance && retiredCoreInstances.has(resInstance)) {
						set({ loading: false });
						return current.accounts;
					}
					if (
						coreInstanceEpoch !== instanceEpochAtStart &&
						(!resInstance || resInstance !== current.coreInstanceId)
					) {
						set({ loading: false });
						return current.accounts;
					}
					const restarted = Boolean(
						resInstance && current.coreInstanceId && resInstance !== current.coreInstanceId,
					);
					const sameInstance = !resInstance || !instanceAtStart || resInstance === instanceAtStart;
					if (
						!restarted &&
						((current.loaded && result.revision < current.revision) ||
							(sameInstance && current.revision > revAtStart && result.revision <= revAtStart))
					) {
						set({ loading: false });
						return current.accounts;
					}
					get().applySnapshot(result);
					return get().accounts;
				} catch (cause) {
					set({ loading: false, loaded: true, error: cause instanceof Error ? cause.message : String(cause) });
					return get().accounts;
				}
			},

			probeHost: () => runOps(m => m.probeHostAction(getApi())),
			addCliStart: req => runOps(m => m.addCliStartAction(ctx(), req)),
			addCliCancel: id => runOps(m => m.addCliCancelAction(id, getApi())),
			cliLoginStatus: id => runOps(m => m.cliLoginStatusAction(id, getApi())),
			addApi: req => runOps(m => m.addApiAction(ctx(), req)),
			addOmp: req => runOps(m => m.addOmpAction(ctx(), req)),
			updateAccount: req => runOps(m => m.updateAccountAction(ctx(), req)),
			verifyAccount: id => runOps(m => m.verifyAccountAction(ctx(), id)),
			removeAccount: id => runOps(m => m.removeAccountAction(ctx(), id)),

			recordTabSelection: (tabId, selection) => {
				set(state => ({ selectionByTab: { ...state.selectionByTab, [tabId]: selection } }));
			},

			reset: () => {
				unsubscribeAccountsSync?.();
				unsubscribeAccountsSync = null;
				boundOnChanged = undefined;
				retiredCoreInstances.clear();
				coreInstanceEpoch = 0;
				set({
					accounts: [],
					revision: 0,
					coreInstanceId: null,
					loaded: false,
					loading: false,
					error: null,
					selectionByTab: {},
				});
			},
		};
	});

	return store;
}
export const useAccountsStore = createAccountsStore();
