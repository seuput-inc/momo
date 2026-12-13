import { useMemo, useState } from "react";
import { findAccountModel, type RegisteredAccount } from "../../shared/accounts";
import { type AccountModelRef, accountModelRefKey } from "../../shared/orchestration";
import type { ModelInfo } from "../../shared/rpc-types";
import { useAccountsStore } from "../stores/accounts";
import { chosenModelOf, useModelStore } from "../stores/model";
import { useTabsStore } from "../stores/tabs";

export function startingSelection(
	tabRef: AccountModelRef | undefined,
	accounts: readonly RegisteredAccount[],
	defaultCoordinator: AccountModelRef | null | undefined,
): AccountModelRef | null {
	if (tabRef && accounts.some(a => a.id === tabRef.accountId)) return tabRef;
	if (defaultCoordinator && accounts.some(a => a.id === defaultCoordinator.accountId)) return defaultCoordinator;
	const first = accounts[0];
	const model = first?.cachedModels[0];
	return first && model ? { accountId: first.id, modelId: model.id, subProvider: model.subProvider ?? null } : null;
}

/** The chip and picker share the pane's choice. Registry order and defaults belong only to unbound tabs. */
export function useCoordinatorSelection(
	tabId: string | null,
	accounts: readonly RegisteredAccount[],
	defaultCoordinator: AccountModelRef | null | undefined,
): AccountModelRef | null {
	const tab = useTabsStore(s => s.tabs.find(t => t.id === tabId));
	const recorded = useAccountsStore(s => (tabId ? s.selectionByTab[tabId] : undefined));
	const liveAccount = useModelStore(s => s.accountId);
	const model = useModelStore(chosenModelOf);
	// Stock OMP reports only the model. The pool owns its registered account and initial selection.
	const accountId = liveAccount ?? tab?.accountId ?? recorded?.accountId;
	if (!accountId) return tab?.device ? null : startingSelection(undefined, accounts, defaultCoordinator);
	const account = accounts.find(a => a.id === accountId);
	if (!account) return null;
	const bound =
		tab?.accountId === accountId && tab.modelId && tab.modelId !== "@default"
			? tab
			: recorded?.accountId === accountId
				? recorded
				: undefined;
	const modelId = model?.id || bound?.modelId;
	if (!modelId) return null;
	// A CLI has one catalog. Only OMP uses the stock provider as the route within the account.
	const provider = account.kind === "omp" && model?.provider !== "omp" ? model?.provider : undefined;
	return {
		accountId,
		modelId,
		subProvider:
			account.kind === "provider_cli"
				? null
				: (model?.subProvider ?? provider ?? (bound?.modelId === modelId ? bound.subProvider : null)),
	};
}

/** Keep the last label only for this pane's exact selection while its catalog row is missing.
 * The live session may not have answered yet. Never borrow a name from another account. */
export function useCoordinatorChip(
	tabId: string | null,
	account: RegisteredAccount | undefined,
	selection: AccountModelRef | null,
	model: ModelInfo | null,
) {
	const modelId = selection?.modelId;
	const subProvider = selection?.subProvider;
	const row = useMemo(
		() => (account && modelId ? findAccountModel(account.cachedModels, modelId, subProvider) : undefined),
		[account, modelId, subProvider],
	);
	const key = account && selection ? `${tabId}:${accountModelRefKey(selection)}` : null;
	const [last, setLast] = useState({ key, name: row?.name });
	const name = row?.name ?? (key === last.key ? last.name : undefined);
	if (last.key !== key || last.name !== name) setLast({ key, name });
	if (!account || !modelId) return null;
	const live = model?.id === modelId ? model : undefined;
	return {
		account,
		model: row ?? {
			id: modelId,
			name: name || live?.name || modelId,
			provider: live?.provider ?? subProvider ?? "omp",
			subProvider,
		},
	};
}
