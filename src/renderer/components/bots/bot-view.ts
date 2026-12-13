/**
 * What the sidebar, the Bots page and the palette say of a bot, decided once from its chats' rows and its items (the
 * sidebar's "one source" rule: a bot row reads its chats' summaries, never a second status). After Orca's
 * `shared/bots/bot-row-line.ts:89-167` (the second line), `bot-sidebar-view.ts:26-105` (sort and filter) and
 * `bot-collapsed-preview.ts:24-33` (the folded faces' order), re-implemented on Momo's rows.
 */

import {
	type BotRowOwners,
	botFolderNamed,
	botFolderOf,
	botRowOwners,
	inBotRoot,
} from "../../../shared/bot-row-owners";
import type { Bot } from "../../../shared/bots";
import type { SessionInfo } from "../../../shared/ipc-types";
import type { ListedItem } from "../../../shared/items-v2";
import { isNativeSessionId } from "../../../shared/native-session";
import { isMomoWorktreeFolder } from "../../../shared/project-origin";
import {
	normalizeSessionPathKey,
	type SessionPathMatchOptions,
	sameSessionPath,
} from "../../../shared/session-path-match";
import type { SessionSummary } from "../../../shared/session-summary";
import type { SidebarProjectsState } from "../../../shared/sidebar-projects";
import type { RowGroup, RowSession } from "../../../shared/sidebar-rows";
import { reorderProjects } from "../../lib/project-order";
import { sessionRun } from "../../lib/session-run";
import { sessionHasContent } from "../../lib/session-title";
import type { SessionTab } from "../../stores/tabs";
import { botPageKey } from "./bot-page";
import { botWorkersOf } from "./bot-workers";

/** The owning host resolves one Home for every viewer. */
export function botChatHome(bot: Bot): string | null {
	return bot.home;
}

/** One chat of a bot as its sidebar row reads it. */
export interface BotChatFacts {
	path: string;
	title: string;
	/** ISO time it last did something. */
	modified: string;
	/** What it waits on the person for, in words (a question, an approval, a child waiting); null when nothing. */
	waiting: string | null;
	running: boolean;
	failed: boolean;
	/** Finished since the person last looked. */
	unread: boolean;
}

export type BotLine =
	| { kind: "paused" }
	| { kind: "waiting"; label: string; chat: string }
	| { kind: "needsYou"; count: number }
	| { kind: "working"; chat: string }
	| { kind: "failed"; chat: string }
	| { kind: "done"; chat: string }
	| { kind: "purpose"; text: string }
	| { kind: "hello" }
	| { kind: "idle" };

export interface BotFacts {
	/** Its chats waiting on the person plus its items set to Needs you. */
	needsYou: number;
	working: boolean;
	failed: boolean;
	unread: boolean;
	/** ISO time of its newest activity (its newest chat, else when it was made). */
	latest: string;
	line: BotLine;
}

const newestFirst = (a: BotChatFacts, b: BotChatFacts) => Date.parse(b.modified) - Date.parse(a.modified);

/**
 * The bot's facts: `chats` are its chats' rows (any order), `itemsNeedingYou` its items waiting on the owner,
 * `busyElsewhere` work of its own no listed chat row shows (`botWorkRuns`: a chat no row lists yet, a worker in a
 * project, an item In progress), so its row still turns the working arc.
 */
export function botFacts(
	bot: Bot,
	chats: readonly BotChatFacts[],
	itemsNeedingYou: number,
	busyElsewhere = false,
): BotFacts {
	const sorted = chats.toSorted(newestFirst);
	// The home chat wins a tie (Orca's bot-row-line.ts:111).
	const home = botChatHome(bot);
	const pick = (match: (chat: BotChatFacts) => boolean) =>
		sorted.find(chat => match(chat) && chat.path === home) ?? sorted.find(match);
	const waiting = pick(chat => chat.waiting !== null);
	const working = pick(chat => chat.running);
	const newest = sorted[0];
	const waitingCount = chats.filter(chat => chat.waiting !== null).length;
	const line: BotLine = bot.paused
		? { kind: "paused" }
		: waiting
			? { kind: "waiting", label: waiting.waiting ?? "", chat: waiting.title }
			: itemsNeedingYou > 0
				? { kind: "needsYou", count: itemsNeedingYou }
				: working
					? { kind: "working", chat: working.title }
					: newest?.failed
						? { kind: "failed", chat: newest.title }
						: newest?.unread
							? { kind: "done", chat: newest.title }
							: bot.specialty
								? { kind: "purpose", text: bot.specialty }
								: chats.length === 0
									? { kind: "hello" }
									: { kind: "idle" };
	return {
		needsYou: waitingCount + itemsNeedingYou,
		working: working !== undefined || busyElsewhere,
		failed: newest?.failed === true,
		unread: chats.some(chat => chat.unread),
		latest: newest && Date.parse(newest.modified) > Date.parse(bot.createdAt) ? newest.modified : bot.createdAt,
		line,
	};
}

/** Whether a session an item links may still be at work: its In progress glyph turns. */
export function itemLive(item: ListedItem): boolean {
	if (!("events" in item)) return item.live === true;
	return item.links.some(link => link.kind === "session" && (link.state === "working" || link.state === "waiting"));
}

/** Whether a working item's linked worker reported `done` and is now idle, awaiting coordinator review/close. */
export function itemWorkerDone(item: ListedItem): boolean {
	if (item.status !== "working" || itemLive(item)) return false;
	if (!("events" in item)) return item.workerDone === true;
	return (
		item.links.some(link => link.kind === "session" && link.state === "done") &&
		item.events.some(event => event.kind === "worker" && event.state === "done")
	);
}

/** How far up a session's openers `botWorkRuns` follows to find the bot's chat (a worker's worker's worker…). */
const OPENER_DEPTH = 8;

/**
 * Whether the bot has work running that its host says runs, read from that host's summaries (`summaries`: the
 * computer the bot lives on, this one's or a paired host's; any backend, omp or not): a session in its folder or one of
 * its chat files (an unsaved new chat too), a worker it opened in a project (`workers` here, `workerLinks` on a paired
 * host; a local worker no summary names yet counts by its record's `working`), a session the host's list (`rows`)
 * says one of its chats or workers opened (`openedBySession`, followed up a few openers: a paired host's worker its
 * shared `workerLinks` does not name yet, or no longer), or one of its items In progress whose session still works
 * (`itemLive`, as its glyph turns).
 */
export function botWorkRuns(
	bot: Bot,
	summaries: readonly SessionSummary[],
	items: readonly ListedItem[],
	options?: SessionPathMatchOptions,
	rows: readonly Pick<
		SessionInfo,
		"path" | "cwd" | "openedBySession" | "viewPath" | "sessionRef" | "ownerTabId"
	>[] = [],
): boolean {
	if (items.some(item => item.status === "working" && itemLive(item))) return true;
	const owners = botRowOwners([bot], options);
	const workers = botWorkersOf(bot);
	const rowOf = (path: string) =>
		rows.find(
			row =>
				sameSessionPath(row.path, path, options) ||
				sameSessionPath(row.viewPath, path, options) ||
				sameSessionPath(row.sessionRef, path, options),
		);
	const rowOfSummary = (summary: SessionSummary) =>
		rowOf(summary.sessionPath) ??
		(summary.tabId !== undefined ? rows.find(row => row.ownerTabId === summary.tabId) : undefined);
	const ownsSession = (path: string, cwd = "") =>
		sameSessionPath(path, bot.home, options) ||
		bot.sessions.some(chat => sameSessionPath(chat, path, options)) ||
		workers.some(worker => sameSessionPath(worker.session, path, options)) ||
		botFolderOf(owners, { path, cwd }) !== undefined;
	// Whether the bot's chat (or a worker of it) opened this session, by the host's own openers.
	const openedByBot = (start: (typeof rows)[number] | undefined) => {
		let row = start;
		for (let depth = 0; row && depth < OPENER_DEPTH; depth++) {
			const opener = row.openedBySession;
			if (!opener || sameSessionPath(opener, row.path, options) || sameSessionPath(opener, row.viewPath, options))
				return false;
			const openerRow = rowOf(opener);
			if (
				ownsSession(opener, openerRow?.cwd) ||
				(openerRow !== undefined &&
					(ownsSession(openerRow.path, openerRow.cwd) ||
						(openerRow.viewPath !== undefined && ownsSession(openerRow.viewPath, openerRow.cwd))))
			)
				return true;
			row = openerRow;
		}
		return false;
	};
	const named = new Set<object>();
	for (const summary of summaries) {
		const summaryRow = rowOfSummary(summary);
		const worker = workers.find(
			known =>
				sameSessionPath(known.session, summary.sessionPath, options) ||
				(summary.tabId !== undefined &&
					(known.session === summary.tabId || (known.tabId !== undefined && known.tabId === summary.tabId))) ||
				(summaryRow !== undefined &&
					(sameSessionPath(known.session, summaryRow.path, options) ||
						sameSessionPath(known.session, summaryRow.viewPath, options) ||
						(summaryRow.ownerTabId !== undefined &&
							(known.session === summaryRow.ownerTabId || known.tabId === summaryRow.ownerTabId)))),
		);
		if (worker) named.add(worker);
		else if (
			botFolderOf(owners, { path: summary.sessionPath, cwd: summary.cwd }) === undefined &&
			!openedByBot(summaryRow)
		)
			continue;
		if (sessionRun(summary).running) return true;
	}
	return workers.some(worker => worker.state === "working" && !named.has(worker));
}

/** How the person's own order names a bot: its id here, its host and id on a paired host (`botPageKey`). */
export function botOrderKey(bot: Pick<Bot, "id" | "device">): string {
	return botPageKey(bot.id, bot.device);
}

/**
 * The person's order after dragging the bot keyed `active` onto `over`'s place among the bots as shown (`shown`, top
 * first); null when either is not shown or nothing moves.
 */
export function reorderBots(shown: readonly Bot[], active: string, over: string): string[] | null {
	const keys = shown.map(botOrderKey);
	if (active === over || !keys.includes(active) || !keys.includes(over)) return null;
	return reorderProjects(keys, active, over);
}

/**
 * The person's whole order after `next` (the shown bots' keys, top first) replaced the shown ones' places in `saved`:
 * a bot not shown now (paused and hidden, or on a paired host that is not listed at the moment) keeps its place
 * instead of falling out of the order and coming back on top. A saved bare id of a shown bot (an order saved before
 * the keys) counts as that bot's place.
 */
export function keepUnshownOrder(saved: readonly string[], shown: readonly Bot[], next: readonly string[]): string[] {
	const taken = new Set([...next, ...shown.map(bot => bot.id)]);
	const queue = [...next];
	const out: string[] = [];
	for (const key of saved) {
		if (!taken.has(key)) {
			if (!out.includes(key)) out.push(key);
		} else if (queue.length > 0) out.push(queue.shift() as string);
	}
	return [...out, ...queue];
}

export const BOT_SORTS = ["manual", "smart", "recent", "name"] as const;
export type BotSort = (typeof BOT_SORTS)[number];

/**
 * The bots in the order the person picked (`manual`: their own order, a bot not in it below, oldest first, so a new bot
 * lands at the bottom; `smart`: the ones that need the person first, then the most recent; `recent`; `name`), paused
 * ones left out when `hidePaused`.
 */
export function sortBots(
	bots: readonly Bot[],
	sort: BotSort,
	order: readonly string[],
	facts: ReadonlyMap<string, BotFacts>,
	hidePaused: boolean,
): Bot[] {
	const placed = (bot: Bot) => {
		// The order names a bot by its key (`botOrderKey`), so a paired host's bot never takes the place of one here
		// with the same id; an order saved before that names it by its bare id.
		const key = botOrderKey(bot);
		const at = order.includes(key) ? order.indexOf(key) : order.indexOf(bot.id);
		// A bot the order does not name yet is newer than every one it does: below them, oldest first, so a new bot
		// lands at the bottom and never pushes the person's order down (the owner's request, #257).
		return at === -1 ? order.length : at;
	};
	const created = (bot: Bot) => {
		const at = Date.parse(bot.createdAt);
		return Number.isFinite(at) ? at : 0;
	};
	const factOf = (bot: Bot) => facts.get(botPageKey(bot.id, bot.device));
	const recency = (bot: Bot) => Date.parse(factOf(bot)?.latest ?? bot.createdAt);
	const collator = new Intl.Collator(undefined, { sensitivity: "base" });
	const shown = bots.filter(bot => !(hidePaused && bot.paused));
	const byPlace = (a: Bot, b: Bot) =>
		placed(a) - placed(b) || created(a) - created(b) || botOrderKey(a).localeCompare(botOrderKey(b));
	switch (sort) {
		case "name":
			return shown.toSorted((a, b) => collator.compare(a.name, b.name) || byPlace(a, b));
		case "recent":
			return shown.toSorted((a, b) => recency(b) - recency(a) || byPlace(a, b));
		case "smart":
			return shown.toSorted(
				(a, b) =>
					Number((factOf(b)?.needsYou ?? 0) > 0) - Number((factOf(a)?.needsYou ?? 0) > 0) ||
					recency(b) - recency(a) ||
					byPlace(a, b),
			);
		default:
			return shown.toSorted(byPlace);
	}
}

/** The faces a folded Bots header shows: who needs the person, then unread, then working, then the rest. */
export function foldedFaces(bots: readonly Bot[], facts: ReadonlyMap<string, BotFacts>): Bot[] {
	const rank = (bot: Bot) => {
		const fact = facts.get(botPageKey(bot.id, bot.device));
		if (!fact) return 3;
		if (fact.needsYou > 0 || fact.failed) return 0;
		if (fact.unread) return 1;
		if (fact.working) return 2;
		return 3;
	};
	return bots.toSorted((a, b) => rank(a) - rank(b));
}

/** Whether `query` finds the bot by its name or what it is for (case- and accent-insensitive). */
export function botMatches(bot: Bot, query: string): boolean {
	const fold = (text: string) =>
		text
			.normalize("NFKD")
			.replace(/\p{Diacritic}/gu, "")
			.toLocaleLowerCase();
	const wanted = fold(query.trim());
	return !wanted || fold(bot.name).includes(wanted) || fold(bot.specialty ?? "").includes(wanted);
}

/** Only join saved files on one host. An older worker without a proven opener stays in its project. */
export function botWorkerChildren<T extends SessionInfo>(
	bot: Bot,
	chats: readonly Pick<SessionInfo, "path">[],
	sessions: ReadonlyMap<string, T>,
	parents: Readonly<Record<string, string>> | undefined,
): Map<string, T[]> {
	const shown = new Set(chats.map(chat => chat.path));
	const children = new Map<string, T[]>();
	for (const worker of botWorkersOf(bot)) {
		const row = sessions.get(worker.session);
		const opener = row?.openedBySession ?? worker.openedBySession;
		if (
			!row ||
			row.promptOriginDevice ||
			(row.device && row.device !== bot.device) ||
			!opener ||
			opener === row.path ||
			!shown.has(opener)
		)
			continue;
		if (worker.openedBySession && opener !== worker.openedBySession) continue;
		if (opener !== bot.home && !bot.sessions.includes(opener)) continue;
		if (parents?.[row.path] !== undefined && parents[row.path] !== opener) continue;
		const siblings = children.get(opener);
		if (siblings) siblings.push(row);
		else children.set(opener, [row]);
	}
	return children;
}

/**
 * What the computer whose bots these are says of its rows that places a bot's chats: its sidebar layout's archived
 * sessions (ids) and parents, the folders it found gone and its bots root. A viewer passes its own computer's facts
 * or a paired host's, never a mix, so every viewer of one computer places the same rows the same way.
 */
export interface BotTreeFacts {
	/** The panel and paired sidebar receive raw catalog rows without this viewer's live tabs. */
	tabs?: readonly SessionTab[];
	summaries?: ReadonlyMap<string, SessionSummary>;
	archived?: readonly string[];
	gone?: readonly string[];
	botsRoot?: string;
	sessionParents?: Readonly<Record<string, string>>;
}

/** A computer's project list (its own, or a paired host's) as the facts its bots' trees read. */
export function botTreeFacts(projects: SidebarProjectsState): BotTreeFacts {
	return {
		...(projects.layout?.archivedSessions ? { archived: projects.layout.archivedSessions } : {}),
		...(projects.gone ? { gone: projects.gone } : {}),
		...(projects.botsRoot ? { botsRoot: projects.botsRoot } : {}),
		...(projects.layout?.sessionParents ? { sessionParents: projects.layout.sessionParents } : {}),
	};
}

/** When stock made a session (its fixed `created`, else its `modified`); oldest first, equal times by path. */
function byCreated(a: SessionInfo, b: SessionInfo): number {
	const at = (row: SessionInfo) => {
		const created = Date.parse(row.created);
		if (Number.isFinite(created)) return created;
		const modified = Date.parse(row.modified);
		return Number.isFinite(modified) ? modified : 0;
	};
	return at(a) - at(b) || (a.path < b.path ? -1 : a.path > b.path ? 1 : 0);
}

/** One bot's rows in the Bots section: every chat (`all`), the ones the filter shows (`chats`) and their workers. */
export interface BotTree<T> {
	all: RowSession[];
	chats: RowSession[];
	children: Map<string, T[]>;
}

/** A row the sidebar's filter finds by its title, its automatic title or its folder (`sidebarRows`' rule). */
function rowMatches(row: SessionInfo, query: string): boolean {
	const wanted = query.trim().toLocaleLowerCase();
	return (
		!wanted ||
		[row.title ?? "", row.firstMessage, row.autoTitle ?? "", row.cwd].some(text =>
			text.toLocaleLowerCase().includes(wanted),
		)
	);
}

/**
 * The one rule every viewer of a computer's bot reads (its own sidebar, a paired device's host section and that
 * device's Bots section): which of the computer's rows are the bot's chats (a row a bot lists, or one working in its
 * folder; skip archived and finished-worktree rows and empty files without a tab; Home first, then oldest first, so a new chat
 * lands at the bottom, #257) and which of its workers nest under which chat (`botWorkerChildren`). `rows` are that
 * computer's rows: the index's with the viewer's live rows (`liveTabId`), by its path rules (`options`). A filter that
 * does not find the bot by name keeps the chats it finds.
 */
export function botTree<T extends SessionInfo & { liveTabId?: string }>(
	bot: Bot,
	rows: readonly T[],
	facts: BotTreeFacts,
	options?: SessionPathMatchOptions,
	query = "",
): BotTree<T> {
	const listing = availableBotRows(rows, bot.device, facts);
	return buildBotTree(bot, listing, facts, options, query);
}

/** The worker lookup includes project rows even when no chat in the project belongs to a bot. */
interface BotListing<T> {
	available: Map<string, T>;
	chats: T[];
	archived: Set<string>;
}

function availableBotRows<T extends RowSession>(
	rows: readonly T[],
	device: string | undefined,
	facts: BotTreeFacts,
): BotListing<T> {
	const archived = new Set(facts.archived);
	const gone = new Set(facts.gone);
	const available = new Map<string, T>();
	for (const row of rows) {
		if (row.device && row.device !== device) continue;
		if (archived.has(row.id)) {
			// Do not re-add an archived journal under its registry or tab identity.
			archived.add(row.path);
			if (row.viewPath) archived.add(row.viewPath);
			continue;
		}
		if (row.liveTabId === undefined) {
			if (!row.catalogHistory && !row.ownerStatus && !sessionHasContent(row)) continue;
			if (!row.heldOnHost && gone.has(row.cwd) && isMomoWorktreeFolder(row.cwd)) continue;
		}
		available.set(row.path, row);
	}
	return { available, chats: [...available.values()], archived };
}

/** The ordinary owner catalog deliberately excludes native bot lanes and journals (sessions/catalog.rs).
 * The owning bot feed lists their actual reopen IDs, oldest first, including on a paired computer.
 * Use the tab while the feed catches up and prefer a listed row when one exists. Never infer a CLI ID
 * from a journal filename (it can be a hash), or put these bot-only rows in the global session list.
 */
function buildBotTree<T extends RowSession>(
	bot: Bot,
	listing: BotListing<T>,
	facts: BotTreeFacts,
	options: SessionPathMatchOptions | undefined,
	query: string,
): BotTree<T> {
	const owners = botRowOwners([bot], options);
	const key = (path: string) => normalizeSessionPathKey(path, options);
	const rows = new Map<string, RowSession>();
	for (const row of listing.chats) {
		const path = row.viewPath && owners.chats.has(key(row.viewPath)) ? row.viewPath : row.path;
		const chat = path === row.path ? row : { ...row, path };
		if (botFolderOf(owners, chat, facts.botsRoot) === undefined) continue;
		if (!listing.archived.has(path) && (!rows.has(key(path)) || chat.catalogHistory)) rows.set(key(path), chat);
	}
	const { archived, available } = listing;
	const live = new Map<string, SessionTab>();
	for (const tab of facts.tabs ?? []) {
		if (tab.device !== bot.device || tab.ghost || tab.placeholder || !tab.sessionPath) continue;
		if (
			!owners.chats.has(key(tab.sessionPath)) &&
			(!bot.home || tab.agentOpened || !sameSessionPath(tab.cwd, bot.folder, options))
		)
			continue;
		live.set(key(tab.sessionPath), tab);
	}
	const home = (row: RowSession) => sameSessionPath(row.path, bot.home, options);
	const all = [...rows.values()].toSorted((a, b) => Number(home(b)) - Number(home(a)) || byCreated(a, b));
	for (const path of [...bot.sessions, ...live.keys()]) {
		const id = key(path);
		const tab = live.get(id);
		if (
			rows.has(id) ||
			sameSessionPath(path, bot.home, options) ||
			archived.has(path) ||
			(tab?.sessionId && archived.has(tab.sessionId)) ||
			(!tab && !isNativeSessionId(path))
		)
			continue;
		const chat: RowSession = {
			id: tab?.sessionId ?? path,
			path: tab?.sessionPath ?? path,
			cwd: bot.folder,
			device: bot.device,
			title: tab?.title || facts.summaries?.get(path)?.title || null,
			firstMessage: "",
			messageCount: 0,
			size: 0,
			status: "unknown",
			created: "",
			modified: "",
			liveTabId: tab?.id,
		};
		rows.set(id, chat);
		all.push(chat);
	}
	const chats = botMatches(bot, query) ? all : all.filter(row => rowMatches(row, query));
	return { all, chats, children: botWorkerChildren(bot, chats, available, facts.sessionParents) };
}

/** How the person left the Bots section on this viewer: the whole section folded, and which bots are unfolded. */
export interface BotChatsView {
	folded: boolean;
	open: readonly string[];
}

/** The bots the Bots section lists: none while it is hidden, a paused one only while shown or searched for. */
export function sidebarListedBots(
	bots: readonly Bot[],
	{ shown, hidePaused, query }: { shown: boolean; hidePaused: boolean; query: string },
): Bot[] {
	return shown ? bots.filter(bot => !bot.paused || !hidePaused || query.length > 0) : [];
}

/**
 * Whether the Bots section draws `bot`'s workers under its chats now (`SidebarBots`: the section and the bot unfolded,
 * or a filter that finds the bot by name). Only then does a worker leave its project: one under a folded bot, a folded
 * section or a bot the filter did not find by name stays in its project, so no session is ever drawn nowhere.
 */
export function botChatsDrawn(bot: Bot, view: BotChatsView, query: string): boolean {
	if (!botMatches(bot, query)) return false;
	return query.length > 0 || (!view.folded && view.open.includes(bot.id));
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
	/** The bots its Bots section lists (`sidebarListedBots`). */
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

/** A free name: `name`, else `name 2`, `name 3`… (Orca's `freeBotName`). */
export function freeBotName(name: string, bots: readonly Bot[]): string {
	const taken = new Set(bots.map(bot => bot.name.toLocaleLowerCase()));
	if (!taken.has(name.toLocaleLowerCase())) return name;
	for (let n = 2; ; n++) if (!taken.has(`${name} ${n}`.toLocaleLowerCase())) return `${name} ${n}`;
}
