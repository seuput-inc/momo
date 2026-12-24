/** What a room's members do now: read by the room (`BotRoom`) and by the side panel's members (`RoomPanel`). */
import type { Bot, Room } from "../../../../shared/bots";
import type { useT } from "../../../lib/i18n";
import { type SessionRun, sessionRun } from "../../../lib/session-run";
import { useHostedSessionsStore } from "../../../stores/hosted-sessions";
import { type SessionTab, useTabsStore } from "../../../stores/tabs";
import { memberChat } from "./room-faces";
import type { LiveMember } from "./room-live";

export interface MemberRun {
	bot: Bot;
	/** The chat it answers the room in, the tab here that holds it and what that chat does. */
	path?: string;
	tab?: SessionTab;
	run: SessionRun | null;
}

export function useMemberRuns(room: Room, members: readonly Bot[]): MemberRun[] {
	const tabs = useTabsStore(s => s.tabs);
	const summaries = useHostedSessionsStore(s => s.summaries);
	return members.map(bot => {
		const { path, tab, summary } = memberChat(room, bot, tabs, summaries);
		return { bot, path, tab, run: path ? sessionRun(summary, tab?.unreadDone) : null };
	});
}

/** What a member asked in the room does: waits for the owner, uses a tool, writes, thinks or is about to start. */
export function memberDoing(t: ReturnType<typeof useT>, live: LiveMember | undefined, run: SessionRun | null): string {
	if (run?.ask) return t("bots.groups.live.waiting");
	if (live?.phase === "tool") return t("bots.groups.live.tool", { tool: live.tool ?? "" });
	if (live?.phase === "writing") return t("bots.groups.live.writing");
	return t(live || run?.running ? "bots.groups.live.thinking" : "bots.groups.live.asked");
}
