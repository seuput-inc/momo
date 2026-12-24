import { useT } from "../lib/i18n";
import { sessionDisplayParts, sessionTitleParts, type TitleParts } from "../lib/session-title";
import { useSessionStore } from "../stores/session";
import { useRuntimeTabId } from "../stores/session-runtime-context";
import { useTabsStore } from "../stores/tabs";
import { useBotHomeName } from "./use-bot-home-name";
import { useSessionList } from "./use-session-list";
import { useTabListRows } from "./use-tab-list-rows";

/**
 * The attached session's name as the sidebar shows it: the name the session
 * holds, else its stored title, else its first prompt, else a placeholder. A
 * name the person set comes with the automatic title beside it (`auto`).
 * The title bar and Insights read this, so one session never has three names.
 */
export function useCurrentSessionTitle(): TitleParts {
	const t = useT();
	const sessionId = useSessionStore(s => s.sessionId);
	const homeName = useBotHomeName();
	const sessionName = useSessionStore(s => s.sessionName);
	const autoTitle = useSessionStore(s => s.autoTitle);
	// Global, like the sidebar: the row is found by id whichever project the tab is in.
	const { sessions } = useSessionList("global");
	const tabId = useRuntimeTabId();
	const tab = useTabsStore(s => s.tabs.find(entry => entry.id === (tabId ?? s.activeTabId)));
	const listedRowOf = useTabListRows();
	// A row can go by another name than the session's own id, and a session just opened has not said its id yet: it is the
	// row its tab was opened from, never a "New session" in between. A session the tab has not moved to yet is not.
	const moved = !!sessionId && tab?.sessionId !== undefined && tab.sessionId !== sessionId;
	const current = sessions.find(session => session.id === sessionId) ?? (tab && !moved ? listedRowOf(tab) : undefined);
	const name = sessionName?.trim();
	if (homeName) return { title: t("bots.chats.homeOf", { name: homeName }) };
	if (name) return sessionTitleParts(name, autoTitle ?? current?.autoTitle);
	const fallback = t(current ? "sidebar.untitled" : "sidebar.newSession");
	return current
		? sessionDisplayParts({ ...current, firstMessage: current.firstMessage ?? "" }, fallback)
		: { title: fallback };
}
