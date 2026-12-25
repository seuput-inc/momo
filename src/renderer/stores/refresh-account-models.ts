import { accountDisplayIdentity, type RegisteredAccount } from "../../shared/accounts";
import type { AvailableModelsResult } from "../../shared/rpc-types";
import { translate } from "../lib/i18n";
import { type AccountsStoreState, useAccountsStore } from "./accounts";
import { useTabsStore } from "./tabs";

// The store's load function is stable across account snapshots, and distinct for each paired connection.
const refreshing = new WeakMap<AccountsStoreState["load"], Promise<void>>();

export function refreshAccountModels(
	store = useAccountsStore.getState(),
	api = window.omp.accounts,
	picker?: { device?: string; tabId?: string },
): Promise<void> {
	const pending = refreshing.get(store.load);
	if (pending) return pending;
	const request = refresh().finally(() => refreshing.delete(store.load));
	refreshing.set(store.load, request);
	return request;

	async function probe(account: RegisteredAccount) {
		// A shared profile's running session owns its catalog, including extension models.
		// The core saves get_available_models for that tab and protects it from CLI probes.
		if (picker && account.storage.kind === "omp_profile" && !account.storage.isolated) {
			const tabs = useTabsStore
				.getState()
				.tabs.filter(
					tab =>
						tab.device === picker.device &&
						tab.accountId === account.id &&
						(!tab.backend || tab.backend.kind === "omp") &&
						(tab.status === "ready" || tab.status === "running"),
				);
			const tab = tabs.find(tab => tab.id === picker.tabId) ?? tabs[0];
			if (tab) {
				const reply = await window.omp.rpc.commandForTab(tab.id, {
					type: "get_available_models",
					forceRefresh: true,
				});
				if (!reply.success) return { ok: false, error: reply.error };
				// A timed-out discovery only returned the old snapshot.
				const data = reply.data as Partial<AvailableModelsResult> | undefined;
				return { ok: !data?.refreshPending };
			}
		}
		return api.verify({ id: account.id, modelsOnly: true });
	}

	async function refresh() {
		const errors = await Promise.all(
			store.accounts
				.filter(a => a.enabled)
				.map(async account => {
					try {
						const result = await probe(account);
						if (result.ok) return null;
						return `${accountDisplayIdentity(account, store.accounts, translate)} — ${result.error ?? translate("modelPicker.refreshFailed")}`;
					} catch (error) {
						return `${accountDisplayIdentity(account, store.accounts, translate)} — ${String(error)}`;
					}
				}),
		);
		await store.load(true);
		if (errors.some(Boolean)) throw new Error(errors.filter(Boolean).join("\n"));
	}
}
