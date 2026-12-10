import { useT } from "../lib/i18n";
import { sessionDisplayParts, sessionTitleParts, type TitleParts } from "../lib/session-title";
import { useSessionStore } from "../stores/session";
import { useBotHomeName } from "./use-bot-home-name";
import { useSessionList } from "./use-session-list";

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
	const current = sessions.find(session => session.id === sessionId);
	const name = sessionName?.trim();
	if (homeName) return { title: t("bots.chats.homeOf", { name: homeName }) };
	if (name) return sessionTitleParts(name, autoTitle ?? current?.autoTitle);
	const fallback = t(current ? "sidebar.untitled" : "sidebar.newSession");
	return current ? sessionDisplayParts(current, fallback) : { title: fallback };
}
