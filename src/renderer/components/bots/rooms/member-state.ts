/** What a room's members do now, for the room, its members panel and its row in the sidebar. */
import { useMemo, useSyncExternalStore } from "react";
import type { Bot, Room } from "../../../../shared/bots";
import type { useT } from "../../../lib/i18n";
import { type SessionRun, sessionRun } from "../../../lib/session-run";
import { useHostedSessionsStore } from "../../../stores/hosted-sessions";
import { useTabsStore } from "../../../stores/tabs";
import { memberChat } from "./room-faces";
import type { LiveMember } from "./room-live";

export interface MemberRun {
	bot: Bot;
	/** The chat it answers the room in, the tab here that holds it and what that chat does. */
	path?: string;
	tabId?: string;
	run: Pick<SessionRun, "ask" | "running"> | null;
}

function subscribeMembers(changed: () => void) {
	const tabs = useTabsStore.subscribe((now, before) => {
		if (now.tabs !== before.tabs) changed();
	});
	const sessions = useHostedSessionsStore.subscribe((now, before) => {
		if (now.summaries !== before.summaries) changed();
	});
	return () => {
		tabs();
		sessions();
	};
}

export function useMemberRuns(room: Room, members: readonly Bot[], answering: ReadonlySet<string>): MemberRun[] {
	// Which summary to read depends on which tab holds the chat. Publish the two together, and
	// only when a member's question, work or the tab that can answer it changed.
	const read = useMemo(() => {
		let previous: MemberRun[] = [];
		return () => {
			const { tabs } = useTabsStore.getState();
			const { summaries } = useHostedSessionsStore.getState();
			const next = members.map(bot => {
				const { path, tab, summary } = memberChat(room, bot, tabs, summaries, answering);
				return { bot, path, tabId: tab?.id, run: path ? sessionRun(summary, tab?.unreadDone) : null };
			});
			const same =
				previous.length === next.length &&
				next.every(({ bot, path, tabId, run }, i) => {
					const old = previous[i];
					return (
						old.bot === bot &&
						old.path === path &&
						old.tabId === tabId &&
						old.run?.ask === run?.ask &&
						old.run?.running === run?.running
					);
				});
			if (!same) previous = next;
			return previous;
		};
	}, [room, members, answering]);
	return useSyncExternalStore(subscribeMembers, read);
}

/** What a member asked in the room does: waits for the owner, uses a tool, writes, thinks or is about to start. */
export function memberDoing(t: ReturnType<typeof useT>, live: LiveMember | undefined, run: MemberRun["run"]): string {
	if (run?.ask) return t("bots.groups.live.waiting");
	if (live?.phase === "tool") return t("bots.groups.live.tool", { tool: live.tool ?? "" });
	if (live?.phase === "writing") return t("bots.groups.live.writing");
	return t(live || run?.running ? "bots.groups.live.thinking" : "bots.groups.live.asked");
}
