/** A group's faces, who of it answers, what all of it has at hand and its one-line preview: what the sidebar's group rows and the group's tab draw, kept apart from the room's view. */
import { useMemo } from "react";
import type { Bot, Room } from "../../../../shared/bots";
import type { ListedBotsState } from "../../../../shared/items-v2";
import { findSessionTab } from "../../../../shared/session-path-match";
import type { SessionSummary } from "../../../../shared/session-summary";
import { cx } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { holdsBot, type RoomRef, roomBots } from "../../../lib/rooms";
import { useBotsStore } from "../../../stores/bots";
import { tabSummary, type useHostedSessionsStore } from "../../../stores/hosted-sessions";
import { sessionPathOptionsForDevice } from "../../../stores/remote";
import type { SessionTab } from "../../../stores/tabs";
import { WorkingArc } from "../../common";
import { BotAvatar, type BotMark, BotMarkDot } from "../BotAvatar";
import { BotWorkCounts, useBotWork } from "../BotWorkCounts";
import { botPageKey } from "../bot-page";

/** Where each face stands, by how many are drawn, and how much of the square it takes. */
const GRID = [
	{ face: 1, at: ["inset-0"] },
	{ face: 0.58, at: ["top-0 left-0", "right-0 bottom-0"] },
	{ face: 0.48, at: ["top-0 left-1/2 -translate-x-1/2", "bottom-0 left-0", "right-0 bottom-0"] },
	{ face: 0.48, at: ["top-0 left-0", "top-0 right-0", "bottom-0 left-0", "right-0 bottom-0"] },
] as const;

/**
 * A group's face: its members' in one square as large as a single bot's (`size`), so a group's row lines up with the
 * bots'. One stands alone, two on the diagonal, three as a triangle, four in the corners; from five on the last corner
 * counts the rest.
 */
export function GroupFaces({
	bots,
	size = 20,
	working,
	mark = null,
}: {
	bots: readonly Bot[];
	size?: number | string;
	working?: ReadonlySet<string>;
	mark?: BotMark;
}) {
	const whole = typeof size === "number" ? `${size}px` : size;
	const shown = bots.length > GRID.length ? bots.slice(0, GRID.length - 1) : bots;
	const { face, at } = GRID[Math.max(0, Math.min(bots.length, GRID.length) - 1)];
	const part = `calc(${whole} * ${face})`;
	return (
		<span
			className="relative block shrink-0"
			data-bot-group-faces={bots.length}
			style={{ width: whole, height: whole }}
		>
			{shown.map((bot, index) => (
				<BotAvatar
					bot={bot}
					className={cx("absolute!", at[index])}
					key={botPageKey(bot.id, bot.device)}
					size={part}
					working={working?.has(bot.id)}
				/>
			))}
			{bots.length > shown.length && (
				<span
					className="absolute right-0 bottom-0 flex items-center justify-center rounded-full bg-(--sc-hover) font-semibold text-(--sc-text-muted) tabular-nums"
					data-bot-group-rest
					style={{ width: part, height: part, fontSize: `calc(${whole} * 0.3)`, lineHeight: 1 }}
				>
					+{bots.length - shown.length}
				</span>
			)}
			{mark && <BotMarkDot mark={mark} />}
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

/** What a group's members have at hand together, and who of them answers in its room now. */
export function useGroupWork(room: Room | undefined) {
	const all = useBotsStore(s => s.state.bots);
	const members = useMemo(() => (room ? roomBots(room, all) : []), [room, all]);
	const answering = useMemo(() => (room ? roomAnswering(room) : new Set<string>()), [room]);
	return { members, answering, work: useBotWork(members) };
}

/**
 * The work of a group as counts, and who answers in it now: named where no count takes the room. `short`: a phone's bar,
 * whose room is the group's name's: only the arc turns.
 */
export function GroupWork({
	members,
	answering,
	work,
	short = false,
}: ReturnType<typeof useGroupWork> & { short?: boolean }) {
	const t = useT();
	const names = members.filter(bot => answering.has(bot.id)).map(bot => bot.name);
	const who = t("bots.groups.answering", { names: names.join(", ") });
	return (
		<span className="flex min-w-0 items-center gap-1.5" data-bot-group-work>
			{work.active.length > 0 && <BotWorkCounts work={work} />}
			{answering.size > 0 && (
				<span className="flex min-w-0 items-center gap-1" data-bot-group-answering title={who}>
					<WorkingArc state="turn" />
					<span className={short ? "sr-only" : "truncate"}>
						{work.active.length > 0 && !short ? t("bots.groups.answeringNow") : who}
					</span>
				</span>
			)}
		</span>
	);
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
