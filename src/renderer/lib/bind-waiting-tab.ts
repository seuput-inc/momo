/**
 * A local tab that waits for an account (`needsAccount`, opened before any account existed) takes the account and model
 * its picker already shows checked (`startingSelection`) once an account exists, as a tab opened now would
 * (`defaultCoordinatorSelection`): the banner never asks the person to pick what is shown picked, and the omp that
 * starts reads its live catalog, which replaces a just-added OMP account's fallback model list (`syncOmpModels`).
 * A tab that had an account or a conversation of its own is left for the person: one whose account was disabled or
 * removed since, and a reopened conversation, which main leaves without `accountId` while its owner is disabled but
 * hands back with its session file and resume handle (that owner in `metadata.accountId`). Its conversation never
 * moves to another account unasked. Loaded on first use, outside the first screen.
 */
import { enabledAccounts } from "../../shared/accounts";
import { useAccountsStore } from "../stores/accounts";
import { useOrchestrationStore } from "../stores/orchestration";
import { onSessionRuntimeReleased } from "../stores/session-runtime-context";
import { useTabsStore } from "../stores/tabs";
import { startingSelection } from "./coordinator-selection";

/** Each tab and selection is tried once: a refused one leaves the banner and the picker to the person. */
const tried = new Set<string>();
onSessionRuntimeReleased(tabId => {
	for (const key of tried) if (key.startsWith(`${tabId}\n`)) tried.delete(key);
});

/** Binds `tabId` to its starting selection when it waits for an account and never had one nor a conversation. */
export async function bindWaitingTab(tabId: string | null | undefined): Promise<boolean> {
	const setSelection = window.omp?.tabs?.setSelection;
	if (!tabId || !setSelection) return false;
	const waiting = () => {
		const tab = useTabsStore.getState().tabs.find(entry => entry.id === tabId);
		return (
			tab?.needsAccount === true &&
			tab.device === undefined &&
			!tab.accountId &&
			tab.resumeHandle == null &&
			!tab.sessionPath &&
			!tab.sessionId &&
			!tab.pendingSessionPath
		);
	};
	if (!waiting()) return false;
	const active = enabledAccounts(useAccountsStore.getState().accounts);
	if (active.length === 0) return false;
	const orchestration = useOrchestrationStore.getState();
	const config = orchestration.loaded ? orchestration.config : await orchestration.load(false);
	const selection = startingSelection(
		useAccountsStore.getState().selectionByTab[tabId],
		enabledAccounts(useAccountsStore.getState().accounts),
		config.defaultCoordinator,
	);
	if (!selection || !waiting()) return false;
	const ref = {
		accountId: selection.accountId,
		modelId: selection.modelId,
		subProvider: selection.subProvider ?? null,
	};
	const key = [tabId, ref.accountId, ref.modelId, ref.subProvider ?? ""].join("\n");
	if (tried.has(key)) return false;
	tried.add(key);
	const result = await setSelection({ tabId, ...ref }).catch(() => ({ ok: false }));
	if (!result.ok) return false;
	useAccountsStore.getState().recordTabSelection(tabId, ref);
	return true;
}
