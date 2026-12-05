import type { ListedBotsState } from "../../shared/items-v2";
import { sameSessionPath } from "../../shared/session-path-match";
import { useBotsStore } from "../stores/bots";
import { sessionPathOptionsForDevice } from "../stores/remote";
import { useRuntimeTabId } from "../stores/session-runtime-context";
import { type SessionTab, useTabsStore } from "../stores/tabs";

/** A side chat in the same folder keeps its own title. */
export function useBotHomeName(): string | undefined {
	const tabId = useRuntimeTabId();
	const tab = useTabsStore(s => s.tabs.find(t => t.id === (tabId ?? s.activeTabId)));
	return useBotsStore(s => botHomeName(tab, s.state.bots));
}

export function botHomeName(tab: SessionTab | undefined, bots: ListedBotsState["bots"]): string | undefined {
	const path = tab?.sessionPath ?? tab?.pendingSessionPath;
	return path
		? bots.find(
				bot =>
					bot.device === tab?.device && sameSessionPath(bot.home, path, sessionPathOptionsForDevice(bot.device)),
			)?.name
		: undefined;
}
