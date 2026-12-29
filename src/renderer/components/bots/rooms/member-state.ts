/** What a room's members do now, for the room, its members panel and its row in the sidebar. */
import { useMemo, useSyncExternalStore } from "react";
import { useShallow } from "zustand/react/shallow";
import type { Bot, Room } from "../../../../shared/bots";
import type { useT } from "../../../lib/i18n";
import { type SessionRun, sessionRun } from "../../../lib/session-run";
import { useBotsStore } from "../../../stores/bots";
import { useHostedSessionsStore } from "../../../stores/hosted-sessions";
import { useTabsStore } from "../../../stores/tabs";
import { memberChat } from "./room-faces";
import type { LiveMember } from "./room-live";
import type { OpenAsk } from "./room-opened";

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
	const offline = useBotsStore(useShallow(s => s.state.remote?.filter(host => !host.online).map(host => host.device)));
	// Which summary to read depends on which tab holds the chat. Publish the two together, and
	// only when a member's question, work or the tab that can answer it changed.
	const read = useMemo(() => {
		let previous: MemberRun[] = [];
		return () => {
			const { tabs } = useTabsStore.getState();
			const { summaries } = useHostedSessionsStore.getState();
			const next = members.map(bot => {
				const { path, tab, summary } = memberChat(room, bot, tabs, summaries, answering);
				const away = offline?.includes(room.device ?? "") || offline?.includes(bot.device ?? "");
				// A closed tab can still have a running summary on its own device. The
				// room's live feed fills in only where that device supplied no summary.
				const run = away
					? { ask: undefined, running: false }
					: summary
						? sessionRun(summary, tab?.unreadDone)
						: null;
				if (run && (summary?.status !== "running" || summary.settling || summary.awaitingConnection))
					run.running = false;
				return { bot, path, tabId: tab?.id, run };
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
	}, [room, members, answering, offline]);
	return useSyncExternalStore(subscribeMembers, read);
}

export function memberRunning(live: LiveMember | undefined, run: MemberRun["run"]): boolean {
	return run?.running ?? live !== undefined;
}

/**
 * What a member asked in the room does: waits for the owner, uses a tool, writes, works on whose message (`ask`) or is
 * about to start.
 */
export function memberDoing(
	t: ReturnType<typeof useT>,
	live: LiveMember | undefined,
	run: MemberRun["run"],
	ask?: OpenAsk,
): string {
	if (run?.ask) return t("bots.groups.live.waiting");
	if (live?.phase === "tool") return t("bots.groups.live.tool", { tool: live.tool ?? "" });
	if (live?.phase === "writing") return t("bots.groups.live.writing");
	if (!live && !run?.running) return t("bots.groups.live.asked");
	// Until the question reached its chat, the member is at something else.
	const from = ask?.turn.delivered ? ask.message : undefined;
	if (from?.author === "owner") return t("bots.groups.live.onYours");
	return from?.name ? t("bots.groups.live.onPost", { name: from.name }) : t("bots.groups.live.thinking");
}
