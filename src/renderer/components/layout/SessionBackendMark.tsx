import { useAccountsStore } from "../../stores/accounts";
import type { SessionTab } from "../../stores/tabs";
import { BackendMark } from "../agent-backends/BackendMark";

/** The session can report its account before the tab list carries a backend.
 * Only local tabs can identify that account in this computer's registry. */
export function SessionBackendMark({ tab }: { tab: SessionTab }) {
	const backend = useAccountsStore(state => {
		if (tab.backend || tab.device || tab.ghost) return tab.backend;
		const id = tab.accountId ?? state.selectionByTab[tab.id]?.accountId;
		return id ? state.accounts.find(account => account.id === id)?.backend : undefined;
	});
	return backend ? <BackendMark backend={backend} className="size-3.5" /> : null;
}
