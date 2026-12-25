/** A group's faces, who of it answers and its one-line preview: what the sidebar's group rows draw, kept apart from the room's view. */
import type { Bot, Room } from "../../../../shared/bots";
import type { ListedBotsState } from "../../../../shared/items-v2";
import { findSessionTab } from "../../../../shared/session-path-match";
import type { SessionSummary } from "../../../../shared/session-summary";
import { cx } from "../../../lib/format";
import { holdsBot, type RoomRef } from "../../../lib/rooms";
import { useBotsStore } from "../../../stores/bots";
import { tabSummary, type useHostedSessionsStore } from "../../../stores/hosted-sessions";
import { sessionPathOptionsForDevice } from "../../../stores/remote";
import type { SessionTab } from "../../../stores/tabs";
import { BotAvatar } from "../BotAvatar";

/** Up to three members' faces, overlapped (Orca's `BotGroupFaces.tsx:1-79`), those at work first; more as a count. */
export function GroupFaces({
	bots,
	size = 20,
	working,
}: {
	bots: readonly Bot[];
	size?: number;
	working?: ReadonlySet<string>;
}) {
	const shown = [...bots]
		.sort((a, b) => Number(working?.has(b.id) ?? false) - Number(working?.has(a.id) ?? false))
		.slice(0, 3);
	return (
		<span className="flex shrink-0 items-center" data-bot-group-faces>
			{shown.map((bot, index) => (
				<span className={cx(index > 0 && "-ml-1.5")} key={bot.id}>
					<BotAvatar bot={bot} size={size} working={working?.has(bot.id)} />
				</span>
			))}
			{bots.length > shown.length && (
				<span className="ml-0.5 text-sc-2xs text-(--sc-text-muted) tabular-nums">
					+{bots.length - shown.length}
				</span>
			)}
		</span>
	);
}

/**
 * The chat `bot` answers `room` in, with the tab here that holds it and what its computer says of it. The same path on
 * another computer is another chat. A paired host from before the rooms' own chats names none: its bot answers in its
 * home chat, which is the room's only while a question is with it.
 */
export function memberChat(
	room: Room,
	bot: Bot,
	tabs: readonly SessionTab[],
	summaries: ReturnType<typeof useHostedSessionsStore.getState>["summaries"],
): { path?: string; tab?: SessionTab; summary?: SessionSummary } {
	const path = room.threads[bot.id] ?? (bot.device && roomAnswering(room).has(bot.id) ? bot.home : undefined);
	if (!path) return {};
	const options = sessionPathOptionsForDevice(bot.device);
	const tab = findSessionTab(tabs, path, bot.device, options);
	const summary = tabSummary({ summaries }, tab ?? { id: "", sessionPath: path, device: bot.device }, options);
	return { path, tab, summary };
}

/** The name of the paired computer that keeps `room` while it is away; undefined: the group can be changed. */
export function useRoomAway(room: RoomRef | undefined): string | undefined {
	return useBotsStore(s => roomAway(room, s.state.remote));
}

export function roomAway(room: RoomRef | undefined, hosts: ListedBotsState["remote"]): string | undefined {
	const host = room?.device ? hosts?.find(known => known.device === room.device) : undefined;
	return host && !host.online ? host.name : undefined;
}

/** The members with a question still open. */
export function roomAnswering(room: Room): Set<string> {
	const answering = new Set<string>();
	for (const message of room.messages)
		for (const turn of message.turns) if (turn.state === "asked") answering.add(turn.bot);
	return answering;
}

/** A group row's second line: its newest post, who wrote it (Orca's `BotGroupLatestSchema`), or that it has none. */
export function roomPreview(room: Room, bots: readonly Bot[], t: (key: string) => string): string {
	const latest = room.messages.at(-1);
	if (!latest) return t("bots.groups.noPosts");
	const who =
		latest.author === "owner"
			? t("bots.items.activity.you")
			: (bots.find(bot => bot.id === latest.author && holdsBot(room, bot))?.name ?? latest.name);
	return `${who}: ${latest.text.replace(/\s+/g, " ").slice(0, 120)}`;
}
