import { useMemo, useState } from "react";
import { findAccountModel, type RegisteredAccount } from "../../shared/accounts";
import { concreteModelId } from "../../shared/model-restore";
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
	for (const ref of [tabRef, defaultCoordinator]) {
		if (!ref) continue;
		const account = accounts.find(a => a.enabled && a.id === ref.accountId);
		if (!account) continue;
		// A partial catalog says nothing about whether a saved selection is still usable.
		if (concreteModelId(ref.modelId)) return ref;
		const row = findAccountModel(account.cachedModels, ref.modelId, ref.subProvider);
		if (row) return { ...ref, modelId: row.id, subProvider: row.subProvider ?? null };
	}
	const preferred = accounts.find(a => a.id === defaultCoordinator?.accountId);
	for (const account of preferred ? [preferred, ...accounts] : accounts) {
		if (!account.enabled) continue;
		const model = account.cachedModels.find(row => concreteModelId(row.id));
		if (model) return { accountId: account.id, modelId: model.id, subProvider: model.subProvider ?? null };
	}
	return null;
}

/** Only stock OMP uses its provider as the route within the registered account. */
export function liveModelRoute(model: ModelInfo | null | undefined, omp: boolean) {
	return model?.subProvider ?? (omp && model?.provider !== "omp" ? model?.provider : undefined);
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
	const liveAlias = useModelStore(s => s.modelAlias);
	const model = useModelStore(chosenModelOf);
	// Stock OMP reports only the model. The pool owns its registered account and initial selection.
	const accountId = liveAccount ?? tab?.accountId ?? recorded?.accountId;
	if (!accountId) return tab?.device ? null : startingSelection(undefined, accounts, defaultCoordinator);
	const account = accounts.find(a => a.id === accountId);
	if (!account) return null;
	const listed = tab?.accountId === accountId ? tab : undefined;
	const saved = recorded?.accountId === accountId ? recorded : undefined;
	const bound = concreteModelId(listed?.modelId) ? listed : saved;
	const modelId = model?.id || concreteModelId(bound?.modelId);
	if (!modelId) {
		// A legacy live selector cannot displace the concrete tab choice or move it to another account.
		const unresolved = liveAlias ?? listed?.modelAlias ?? listed?.modelId;
		const alias =
			saved ?? (unresolved ? { accountId, modelId: unresolved, subProvider: listed?.subProvider } : undefined);
		return alias ? startingSelection(alias, [account], defaultCoordinator) : null;
	}
	return {
		accountId,
		modelId,
		subProvider:
			account.kind === "provider_cli"
				? null
				: (liveModelRoute(model, account.kind === "omp") ??
					(bound?.modelId === modelId ? bound.subProvider : null)),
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
			name: name || concreteModelId(live?.name) || modelId,
			provider: live?.provider ?? subProvider ?? "omp",
			subProvider,
		},
	};
}
