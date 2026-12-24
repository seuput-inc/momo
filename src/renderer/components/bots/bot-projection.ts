/**
 * What the sidebar draws of a computer's rows and bots: where a bot's chats unfold, and which projects keep its workers
 * (panels-sidebar.md). Apart from `bot-view.ts`, which the phone's first screen loads.
 */
import { type BotRowOwners, botFolderNamed, botFolderOf, inBotRoot } from "../../../shared/bot-row-owners";
import type { Bot, Room } from "../../../shared/bots";
import type { SessionInfo } from "../../../shared/ipc-types";
import { normalizeSessionPathKey, type SessionPathMatchOptions } from "../../../shared/session-path-match";
import type { RowGroup } from "../../../shared/sidebar-rows";
import {
	availableBotRows,
	type BotListing,
	type BotTree,
	type BotTreeFacts,
	botMatches,
	buildBotTree,
} from "./bot-view";

/**
 * How the person left the Bots and Bot groups sections on this viewer: each section folded, and what is unfolded (a
 * bot under Bots by its id, a group by its id, a member's chats under its group by `memberChatsKey`).
 */
export interface BotChatsView {
	folded: boolean;
	groupsFolded?: boolean;
	open: readonly string[];
	rooms?: readonly Pick<Room, "id" | "members">[];
}

/** What `BotChatsView.open` names a member's chats under one group by. */
export function memberChatsKey(room: Pick<Room, "id">, bot: Pick<Bot, "id">): string {
	return `${room.id}/${bot.id}`;
}

/** The bots a group lists: each shows under its group, in the sidebar and in the drawer's rail, and not on its own. */
export function groupedBots(rooms: readonly Pick<Room, "members">[]): Set<string> {
	return new Set(rooms.flatMap(room => room.members));
}

/**
 * The one place the two sections draw `bot`'s chats now, by its key in `BotChatsView.open`: its row under Bots for a
 * bot in no group, else its row under the first unfolded group it is unfolded in. None while they are folded away.
 */
export function botChatsPlace(bot: Pick<Bot, "id">, view: BotChatsView): string | undefined {
	const rooms = (view.rooms ?? []).filter(room => room.members.includes(bot.id));
	if (rooms.length === 0) return !view.folded && view.open.includes(bot.id) ? bot.id : undefined;
	if (view.groupsFolded) return undefined;
	const room = rooms.find(entry => view.open.includes(entry.id) && view.open.includes(memberChatsKey(entry, bot)));
	return room && memberChatsKey(room, bot);
}

/**
 * The bots the Bots and Bot groups sections list: none while they are hidden, a paused one only while shown, searched
 * for or in a group, whose members (`rooms`) are all listed whatever Bots hides.
 */
export function sidebarListedBots(
	bots: readonly Bot[],
	{
		shown,
		hidePaused,
		query,
		rooms = [],
	}: { shown: boolean; hidePaused: boolean; query: string; rooms?: BotChatsView["rooms"] },
): Bot[] {
	if (!shown) return [];
	return bots.filter(
		bot => !bot.paused || !hidePaused || query.length > 0 || rooms.some(room => room.members.includes(bot.id)),
	);
}

/**
 * Whether the sidebar draws `bot`'s workers under its chats now (`botChatsPlace`, or a filter that finds the bot by
 * name: it lists every bot it finds under Bots, unfolded, and none under its groups). Only then does a worker leave
 * its project: one under a folded bot, a folded section or a bot the filter did not find by name stays in its project,
 * so no session is ever drawn nowhere.
 */
export function botChatsDrawn(bot: Bot, view: BotChatsView, query: string): boolean {
	if (!botMatches(bot, query)) return false;
	return query.length > 0 || botChatsPlace(bot, view) !== undefined;
}

/** The sidebar's one projection of a computer's rows and bots (`sidebarBotProjection`). */
export interface SidebarBotProjection<G, T> {
	/** The projects: the computer's groups without its bots' folders and without the workers a drawn bot holds. */
	groups: G[];
	/** Each listed bot's tree by its id; a bot whose chats are not drawn holds no worker (`botChatsDrawn`). */
	trees: Map<string, BotTree<T>>;
	/** Rows a drawn bot holds under its chats: no row of their project. */
	nested: ReadonlySet<string>;
}

/**
 * The projects and Bots-section trees of one computer, for every viewer of it: its own sidebar (local) and a paired
 * device's section of it and Bots section (remote) call this with the same kind of inputs, so given the same host data
 * and the same view they draw the same projects and bots, and a worker leaves its project only for a bot that draws it.
 */
export function sidebarBotProjection<G extends RowGroup, T extends SessionInfo & { liveTabId?: string }>(input: {
	groups: readonly G[];
	/** Every bot of the computer (`botRowOwners`): their folders are no projects, listed or not. */
	owners: BotRowOwners;
	/** The bots its two bot sections list (`sidebarListedBots`). */
	bots: readonly Bot[];
	rows: readonly T[];
	facts: BotTreeFacts;
	options?: SessionPathMatchOptions;
	query: string;
	view: BotChatsView;
}): SidebarBotProjection<G, T> {
	const trees = new Map<string, BotTree<T>>();
	const nested = new Set<string>();
	// Check ordinary project rows once per host, retaining each bot's own membership check for
	// aliases and for registered chats whose working folder changed.
	const listings = new Map<string | undefined, BotListing<T>>();
	for (const bot of input.bots) {
		let listing = listings.get(bot.device);
		if (!listing) {
			listing = availableBotRows(input.rows, bot.device, input.facts);
			if (input.bots.length > 1) {
				listing.chats = listing.chats.filter(
					row =>
						botFolderOf(input.owners, row, input.facts.botsRoot) !== undefined ||
						(row.viewPath && input.owners.chats.has(normalizeSessionPathKey(row.viewPath, input.options))),
				);
			}
			listings.set(bot.device, listing);
		}
		const tree = buildBotTree(bot, listing, input.facts, input.options, input.query);
		if (!botChatsDrawn(bot, input.view, input.query)) tree.children = new Map();
		for (const workers of tree.children.values()) for (const worker of workers) nested.add(worker.path);
		trees.set(bot.id, tree);
	}
	return {
		groups: withoutBotWorkers(withoutBotFolders(input.groups, input.owners, input.facts.botsRoot), nested),
		trees,
		nested,
	};
}

/** A device's project groups without its bots' folders (each bot's chats list under it in the Bots section). */
export function withoutBotFolders<T extends { cwd: string }>(
	groups: readonly T[],
	owners: BotRowOwners,
	root?: string,
): T[] {
	return groups.filter(
		group => !inBotRoot(group.cwd, root, owners.options) && botFolderNamed(owners, group.cwd) === undefined,
	);
}

function withoutBotWorkers<G extends RowGroup>(groups: G[], nested: ReadonlySet<string>): G[] {
	if (!nested.size) return groups;
	return groups.flatMap(group => {
		const sessions = group.sessions.filter(row => !nested.has(row.path));
		const folded = group.folded.filter(row => !nested.has(row.path));
		if (sessions.length === group.sessions.length && folded.length === group.folded.length) return [group];
		return sessions.length || folded.length || group.listed || group.open
			? [{ ...group, sessions, folded, sleeping: group.sleeping.filter(path => !nested.has(path)) }]
			: [];
	});
}
