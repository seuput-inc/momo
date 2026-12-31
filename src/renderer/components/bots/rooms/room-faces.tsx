/** A group's faces, who of it answers, what all of it has at hand and its one-line preview: what the sidebar's group rows and the group's tab draw, kept apart from the room's view. */
import { useMemo } from "react";
import { useShallow } from "zustand/react/shallow";
import type { Bot, Room, RoomMessage } from "../../../../shared/bots";
import type { ListedBotsState } from "../../../../shared/items-v2";
import { findSessionTab } from "../../../../shared/session-path-match";
import type { SessionSummary } from "../../../../shared/session-summary";
import { cx } from "../../../lib/format";
import type { useT } from "../../../lib/i18n";
import { holdsBot, type RoomRef, roomBots } from "../../../lib/rooms";
import { listedBotItems, useBotsStore } from "../../../stores/bots";
import { tabSummary, type useHostedSessionsStore } from "../../../stores/hosted-sessions";
import { sessionPathOptionsForDevice } from "../../../stores/remote";
import type { SessionTab } from "../../../stores/tabs";
import { BotAvatar, type BotMark, BotMarkDot } from "../BotAvatar";
import { useBotWork } from "../BotWorkCounts";
import { botPageKey } from "../bot-page";
import { botsLive } from "../bot-view";
import { useWorkingBots } from "../use-working-bots";
import type { OpenAsk } from "./room-opened";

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
	answering?: ReadonlySet<string>,
): { path?: string; tab?: SessionTab; summary?: SessionSummary } {
	const path =
		room.threads[bot.id] ?? (bot.device && (answering ?? roomAnswering(room)).has(bot.id) ? bot.home : undefined);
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

/** One row per member: its current question, else the one it is asked next (core `RoomRecord::next_turn`). */
export function openRoomTurns(room: Room) {
	const open = new Map<string, OpenAsk>();
	for (const message of room.messages)
		for (const turn of message.turns) {
			if (turn.state !== "asked") continue;
			const held = open.get(turn.bot);
			const first = message.author === "owner" && held?.message.author !== "owner" && !held?.turn.delivered;
			if (!held || turn.delivered || first) open.set(turn.bot, { message, turn });
		}
	return open;
}

/** Neither a saved question nor those behind it are running. */
export function roomAnswering(room: Room): Set<string> {
	const answering = new Set<string>();
	for (const [bot, { turn }] of openRoomTurns(room)) if (!turn.error) answering.add(bot);
	return answering;
}

/** What a group's members have at hand together, and who of them answers in its room now. */
export function useGroupWork(room: Room | undefined) {
	const all = useBotsStore(useShallow(s => s.state.bots));
	const members = useMemo(() => (room ? roomBots(room, all) : []), [room, all]);
	const answering = useMemo(() => (room ? roomAnswering(room) : new Set<string>()), [room]);
	const { working: busy } = useWorkingBots(members, room ? [room] : []);
	const working = new Set(answering);
	for (const bot of busy) working.add(bot.id);
	return { members, answering, working, work: useBotWork(members) };
}

/** Whether a group is at work, as its tab says with a session tab's spinner: a member answers in its room, or work of one runs. */
export function roomWorking(state: ListedBotsState, room: Room | undefined, working?: ReadonlySet<Bot>): boolean {
	if (!room) return false;
	if (roomAnswering(room).size > 0) return true;
	const members = roomBots(room, state.bots);
	return (
		members.some(bot => working?.has(bot)) ||
		botsLive(
			members,
			members.flatMap(bot => listedBotItems(state, bot.device, bot.id)),
		)
	);
}

export function relayLabel(relay: NonNullable<RoomMessage["relay"]>, t: ReturnType<typeof useT>) {
	return t(`bots.groups.relay.${relay.direction}`, { name: relay.peer });
}

/** A group row's second line: its newest post, who wrote it (Orca's `BotGroupLatestSchema`), or that it has none. */
export function roomPreview(room: Room, bots: readonly Bot[], t: ReturnType<typeof useT>): string {
	const latest = room.messages.at(-1);
	if (!latest) return t("bots.groups.noPosts");
	const who =
		latest.author === "owner"
			? t("bots.items.activity.you")
			: (bots.find(bot => bot.id === latest.author && holdsBot(room, bot))?.name ?? latest.name);
	const heading = latest.relay ? `${who} · ${relayLabel(latest.relay, t)}` : who;
	const preview = latest.text || (latest.uiMessages?.length ? t("bots.groups.sharedCard") : "");
	return `${heading}: ${preview.replace(/\s+/g, " ").slice(0, 120)}`;
}
