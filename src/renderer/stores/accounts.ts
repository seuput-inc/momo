/**
 * Renderer Zustand store for Account-First 1:N registered accounts and
 * per-tab Coordinator account/model selections.
 */

import { create } from "zustand";
import type {
	AccountMutationResponse,
	AccountsAddApiRequest,
	AccountsAddCliStartRequest,
	AccountsAddCliStartResponse,
	AccountsAddOmpRequest,
	AccountsProbeHostResponse,
	AccountsRemoveResponse,
	AccountsUpdateRequest,
	RegisteredAccount,
} from "../../shared/accounts";
import type { AccountModelRef } from "../../shared/orchestration";

export interface AccountsStoreState {
	accounts: RegisteredAccount[];
	revision: number;
	loaded: boolean;
	loading: boolean;
	error: string | null;
	/** Per-tab active Coordinator selection (accountId + modelId). */
	selectionByTab: Record<string, AccountModelRef>;
	/** Load registered accounts once (or force refresh). */
	load(force?: boolean): Promise<RegisteredAccount[]>;
	probeHost(): Promise<AccountsProbeHostResponse | null>;
	addCliStart(request: AccountsAddCliStartRequest): Promise<AccountsAddCliStartResponse>;
	addCliCancel(loginId: string): Promise<boolean>;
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

export const useAccountsStore = create<AccountsStoreState>((set, get) => ({
	accounts: [],
	revision: 0,
	loaded: false,
	loading: false,
	error: null,
	selectionByTab: {},

	load: async (force = false) => {
		const api = accountsApi();
		if (!api) {
			set({ loaded: true, loading: false });
			return get().accounts;
		}
		if (get().loaded && !force && !get().error) {
			return get().accounts;
		}
		set({ loading: true, error: null });
		try {
			const result = await api.list();
			set({
				accounts: result.accounts,
				revision: result.revision,
				loaded: true,
				loading: false,
				error: null,
			});
			return result.accounts;
		} catch (cause) {
			set({
				loading: false,
				loaded: true,
				error: cause instanceof Error ? cause.message : String(cause),
			});
			return get().accounts;
		}
	},

	probeHost: async () => {
		const api = accountsApi();
		if (!api) return null;
		return api.probeHost();
	},

	addCliStart: async request => {
		const api = accountsApi();
		if (!api) return { loginId: "", status: "error", error: "Accounts API unavailable" };
		const response = await api.addCliStart(request);
		if (response.account) {
			await get().load(true);
		}
		return response;
	},

	addCliCancel: async loginId => {
		const api = accountsApi();
		if (!api) return false;
		const res = await api.addCliCancel({ loginId });
		return res.ok;
	},

	addApi: async request => {
		const api = accountsApi();
		if (!api) return { ok: false, error: "Accounts API unavailable" };
		const response = await api.addApi(request);
		if (response.ok) {
			await get().load(true);
		}
		return response;
	},

	addOmp: async request => {
		const api = accountsApi();
		if (!api) return { ok: false, error: "Accounts API unavailable" };
		const response = await api.addOmp(request);
		if (response.ok) {
			await get().load(true);
		}
		return response;
	},

	updateAccount: async request => {
		const api = accountsApi();
		if (!api) return { ok: false, error: "Accounts API unavailable" };
		const response = await api.update(request);
		if (response.ok && response.account) {
			const updated = response.account;
			set(state => ({
				accounts: state.accounts.map(item => (item.id === updated.id ? updated : item)),
				revision: state.revision + 1,
			}));
		}
		return response;
	},

	verifyAccount: async id => {
		const api = accountsApi();
		if (!api) return { ok: false, error: "Accounts API unavailable" };
		const response = await api.verify({ id });
		if (response.ok && response.account) {
			const verified = response.account;
			set(state => ({
				accounts: state.accounts.map(item => (item.id === verified.id ? verified : item)),
				revision: state.revision + 1,
			}));
		}
		return response;
	},

	removeAccount: async id => {
		const api = accountsApi();
		if (!api) return { ok: false, error: "Accounts API unavailable" };
		const response = await api.remove({ id });
		if (response.ok) {
			set(state => {
				const nextSelectionByTab: Record<string, AccountModelRef> = {};
				for (const [tabId, ref] of Object.entries(state.selectionByTab)) {
					if (ref.accountId !== id) nextSelectionByTab[tabId] = ref;
				}
				return {
					accounts: state.accounts.filter(item => item.id !== id),
					revision: state.revision + 1,
					selectionByTab: nextSelectionByTab,
				};
			});
		}
		return response;
	},

	recordTabSelection: (tabId, selection) => {
		set(state => ({
			selectionByTab: { ...state.selectionByTab, [tabId]: selection },
		}));
	},

	reset: () => {
		set({
			accounts: [],
			revision: 0,
			loaded: false,
			loading: false,
			error: null,
			selectionByTab: {},
		});
	},
}));
