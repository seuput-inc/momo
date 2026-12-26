import { filesTabDevice } from "../../shared/ipc-types";
import { useRemoteStore } from "../stores/remote";
import { useRuntimeTabId } from "../stores/session-runtime-context";
import { useTabsStore } from "../stores/tabs";

/**
 * A file can mount before the tab attaches or its computer reconnects.
 * In a group the file scope names the author and computer directly, without a live tab.
 */
export function useTabFiles() {
	const tabId = useRuntimeTabId() ?? undefined;
	const device = useTabsStore(state => state.tabs.find(tab => tab.id === tabId)?.device) ?? filesTabDevice(tabId);
	const attaching = useTabsStore(state => {
		const tab = state.tabs.find(entry => entry.id === tabId);
		return (
			tab?.ghost ||
			(!!tab?.device && (tab.status === "asleep" || tab.status === "starting" || tab.status === "restarting"))
		);
	});
	const waiting = useRemoteStore(state => {
		if (attaching || state.awaitingReconnectState) return true;
		const link = device && state.state?.hosts.find(entry => entry.deviceId === device)?.state;
		// A failed early read retries when the first snapshot changes an unknown link to online.
		return link ? link !== "online" : undefined;
	});
	return { tabId, device, waiting };
}
