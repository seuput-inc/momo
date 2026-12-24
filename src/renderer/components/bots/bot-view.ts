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
import { type Bot, type BotWorker, type BotWorkerLive, linkedWorkerIndex, type Room } from "../../../shared/bots";
import type { SessionInfo } from "../../../shared/ipc-types";
import type { ListedItem } from "../../../shared/items-v2";
import { isNativeSessionId } from "../../../shared/native-session";
import { isMomoWorktreeFolder } from "../../../shared/project-origin";
import {
	isPathWithin,
	normalizeSessionPathKey,
	type SessionPathMatchOptions,
	sameSessionPath,
} from "../../../shared/session-path-match";
import type { SessionSummary } from "../../../shared/session-summary";
import type { SidebarProjectsState } from "../../../shared/sidebar-projects";
import type { RowGroup, RowSession } from "../../../shared/sidebar-rows";
import { botTabPath, indexBotChatTabs } from "../../lib/bot-session";
import { reorderProjects } from "../../lib/project-order";
import { sessionHasContent } from "../../lib/session-title";
import { itemSessionRefs, sessionWork, type WorkRow } from "../../lib/session-work";
import type { ClosedTab, SessionTab } from "../../stores/tabs";
import type { HomeWork } from "./bot-home-order";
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

/** Who an item's row speaks for. */
export interface ItemWorkers<W extends BotWorker = BotWorker> {
	/** Whose work the item is. */
	worker?: W;
	/** A session that looks at that work and has no branch of its own: a cross review, a one-off check (#762). */
	reviewer?: W;
	/** Sessions no item names, at work in its worker's checkout: this row stands for them instead of one of their own. */
	guests: readonly W[];
	/** More than one of them is at work, so what the host adds up for the item is no single session's. */
	several?: true;
}

export const NO_ITEM_WORKERS: ItemWorkers = { guests: [] };

/**
 * One index per bot. Among an item's matches (its id, a linked session or tab) a running one wins, then the one whose
 * reservation holds the item (of several running, that one too), then, from a host too old to say who that is, the
 * newest. A session with no branch of its own that came after the holder (else after the one that made the item's
 * branch), or that works in that one's checkout, is its reviewer and never takes its place: the branch still waits when
 * the review ends.
 */
export function itemWorkerIndex<W extends BotWorker>(workers: readonly W[]) {
	const byId = new Map<string, number[]>();
	const linked = linkedWorkerIndex(workers);
	const places = new Map<W, number>();
	// The checkouts workers made for their branches; none for one that works in a folder it was given.
	const checkouts: { folder: string; device?: string; at: number }[] = [];
	for (const [at, worker] of workers.entries()) {
		places.set(worker, at);
		if (worker.itemId !== undefined) {
			const known = byId.get(worker.itemId);
			if (known) known.push(at);
			else byId.set(worker.itemId, [at]);
		}
		const folder = worker.branch && (worker.worktree || worker.cwd);
		if (folder) checkouts.push({ folder, device: worker.device, at });
	}
	const guestsOf = new Map<number, number[]>();
	if (checkouts.length > 0)
		for (const [at, worker] of workers.entries()) {
			if (worker.state === "closed" || worker.branch || worker.itemId || !worker.cwd) continue;
			// The same path on another computer is another folder.
			const host = checkouts.findLast(
				({ folder, device }) => device === worker.device && isPathWithin(worker.cwd, folder),
			);
			if (!host) continue;
			const guests = guestsOf.get(host.at);
			if (guests) guests.push(at);
			else guestsOf.set(host.at, [at]);
		}
	const runs = (at: number) => workers[at].state === "working";
	function speaker(matches: readonly number[], holder?: number): W | undefined {
		const open = matches.filter(at => workers[at].state !== "closed");
		const held = holder !== undefined && open.includes(holder) ? holder : undefined;
		const at =
			held !== undefined && runs(held) ? held : (open.findLast(runs) ?? (holder === undefined ? open.at(-1) : held));
		return at === undefined ? undefined : workers[at];
	}
	return (item: ListedItem, links = itemSessionRefs(item)): ItemWorkers<W> => {
		const named = links.flatMap(ref => linked(ref, item.id).map(worker => places.get(worker) ?? -1));
		const own = [...new Set([...(byId.get(item.id) ?? []), ...named])].sort((a, b) => a - b);
		if (own.length === 0) return NO_ITEM_WORKERS as ItemWorkers<W>;
		const holder = own.findLast(at => workers[at].holdsItem && workers[at].itemId === item.id);
		const made = holder ?? own.find(at => workers[at].branch);
		const reviews = (at: number) => made !== undefined && at > made && !workers[at].branch;
		const guests = own.flatMap(at => guestsOf.get(at) ?? []).filter(at => !own.includes(at));
		const reviewers = [...own.filter(reviews), ...guests].sort((a, b) => a - b);
		return {
			worker: speaker(
				own.filter(at => !reviews(at)),
				holder,
			),
			reviewer: speaker(reviewers),
			guests: guests.map(at => workers[at]),
			...([...own, ...guests].filter(runs).length > 1 && { several: true as const }),
		};
	};
}

/** An idle worker can have a branch awaiting review even before its report reaches the item feed. */
export function workerMark(worker: BotWorker | undefined) {
	if (worker?.state === "working") return "working";
	if (worker?.state === "idle" && worker.branch) return "review";
	return undefined;
}

/** Sort and draw the same state. A live session takes precedence over an earlier worker's result, except one that
 * reviews it. A branchless worker needs a done report before its idle row can be ready for review. */
export function itemWork(
	item: ListedItem,
	{ worker, reviewer }: Pick<ItemWorkers, "worker" | "reviewer">,
	live: boolean,
): HomeWork | undefined {
	const mark = workerMark(worker);
	if (mark === "working") return "running";
	if (reviewer?.state === "working") return "reviewing";
	if (live) return "running";
	if (mark === "review" || itemWorkerDone(item)) return "review";
	return undefined;
}

/** The one session a working row speaks for and what that session does now. */
export interface ItemRowSession<W extends BotWorker> {
	worker?: W;
	live: RowReading;
	/** Nobody else works on the item, so the host's figures for it are this session's. */
	alone: boolean;
}

type RowReading = Omit<BotWorkerLive, "elapsed"> & { since?: number };

/**
 * Whose row it is: the reviewer's while one reviews, else the worker's. What the row says, its clock and figures, its
 * Open and its Stop are all that session's (#762). The host's `line` is the item's: it names one session but adds up
 * every running one, so its figures count only for a session that works alone, and an older host that names none means
 * the only one there is. While the worker rests and the line is another session's, the row says what that one does and
 * offers no action, since Stop and Open would reach the wrong one.
 */
export function rowSession<W extends BotWorker & { live?: RowReading }>(
	work: HomeWork | undefined,
	{ worker, reviewer, several }: ItemWorkers<W>,
	line: (RowReading & { session?: string }) | undefined,
): ItemRowSession<W> {
	const target = work === "reviewing" ? reviewer : worker;
	const runs = target?.state === "working";
	const own =
		line?.session === undefined ? !several : line.session === target?.session || line.session === target?.tabId;
	if (line && !own && !runs) return { live: line, alone: true };
	const { usageTotal, tokensPerSecond, estimatedRate, ...said } = line ?? {};
	const figures = several ? {} : { usageTotal, tokensPerSecond, estimatedRate };
	return {
		worker: target,
		live: { ...(own && { ...figures, ...said }), ...(runs && target.live) },
		alone: own && !several,
	};
}

/** Count an item once, even with several workers. The feed only lists open items, so a worker
 * naming an item outside the feed must not bring an archived item back as standalone work. */
export function botWorkCounts(items: readonly ListedItem[], workers: readonly BotWorker[] = []) {
	const counts = { needs_you: 0, review: 0, working: 0, waiting: 0, planned: 0 };
	let reviewOnly = 0;
	const findWorker = workers.length ? itemWorkerIndex(workers) : undefined;
	const linkedTo = linkedWorkerIndex(workers);
	const linked = new Set<BotWorker>();
	for (const item of items) {
		const refs = findWorker ? itemSessionRefs(item) : [];
		for (const ref of refs) for (const worker of linkedTo(ref, item.id)) linked.add(worker);
		if (item.closedAt || item.status === "done" || item.status === "canceled") continue;
		const found = findWorker?.(item, refs) ?? NO_ITEM_WORKERS;
		for (const guest of found.guests) linked.add(guest);
		if (item.status === "working") {
			const work = itemWork(item, found, itemLive(item));
			if (work === "review" || work === "reviewing") {
				counts.review++;
				if (work === "review" && !found.worker?.branch) reviewOnly++;
				continue;
			}
		}
		counts[item.status]++;
	}
	for (const worker of workers) {
		if (worker.itemId || worker.itemNumber || linked.has(worker)) continue;
		const mark = workerMark(worker);
		if (mark) counts[mark]++;
	}
	// A standalone worker gets the review mark only when it has a branch.
	return { counts, reviewOnly };
}

/** The bot face includes its chats as well as their workers. Older item feeds may only report a live link. */
export function botWorkRuns(
	bot: Bot,
	summaries: readonly SessionSummary[],
	items: readonly ListedItem[],
	options?: SessionPathMatchOptions,
	rows: readonly WorkRow[] = [],
): boolean {
	return (
		sessionWork({ bot, summaries, items, options, rows }) > 0 ||
		items.some(item => item.status === "working" && itemLive(item))
	);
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
	owners = botRowOwners([bot]),
): Map<string, T[]> {
	const shown = new Set(chats.map(chat => chat.path));
	const children = new Map<string, T[]>();
	const placed = new Set<string>();
	for (const worker of botWorkersOf(bot)) {
		// The rows are the bot's computer's: the one at another computer's path is another session.
		if (worker.device && worker.device !== bot.device) continue;
		if (placed.has(worker.session) || worker.session === bot.home || bot.sessions.includes(worker.session)) continue;
		// A stale worker link must not put a previous chat back under its opener.
		if (owners.replacements.size && owners.replacements.has(normalizeSessionPathKey(worker.session, owners.options)))
			continue;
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
		placed.add(worker.session);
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
	/** This viewer's tabs, including the current identities of any live-only rows. */
	tabs?: readonly SessionTab[];
	closedTabs?: readonly ClosedTab[];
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

/** Map live and stale rows to the bot's registered paths without changing any tab.
 * A tab and the registry can each be one or more handoffs ahead of the other. */
function botChatPaths(bot: Bot, owners: BotRowOwners, facts: BotTreeFacts) {
	const options = owners.options;
	const key = (path: string) => normalizeSessionPathKey(path, options);
	const live = new Map<string, SessionTab>();
	const byTab = new Map<string, string>();
	const replaced = owners.replacements;
	const tabs = facts.tabs ?? [];
	let tabFor: ReturnType<typeof indexBotChatTabs> | undefined;
	for (const tab of tabs) {
		const path = botTabPath(bot, tab, options);
		if (!path) continue;
		const id = key(path);
		if (!owners.chats.has(id) && (!bot.home || tab.agentOpened || !sameSessionPath(tab.cwd, bot.folder, options)))
			continue;
		if (path !== tab.sessionPath) byTab.set(tab.id, path);
		// Only collisions need a second look. The same direct tab must win here and in the row's menu.
		if (live.has(id)) {
			tabFor ??= indexBotChatTabs(tabs, bot, options);
			if (tabFor(path) !== tab) continue;
		}
		live.set(id, tab);
	}
	const closedTitles = new Map<string, string>();
	for (const closed of facts.closedTabs ?? []) {
		if (closed.device !== bot.device || !closed.title) continue;
		const id = key(closed.sessionPath);
		closedTitles.set(key(replaced.get(id) ?? id), closed.title);
	}
	return { live, byTab, replaced, closedTitles };
}

// A previous file can supply a label and dates until this chat is indexed.
// Never copy its catalog identity, opening references or live owner into the new row.
function unlistedChat(bot: Bot, path: string, previous?: SessionInfo): RowSession {
	return {
		id: path,
		path,
		cwd: bot.folder,
		device: bot.device,
		title:
			bot.sessionTitles && Object.hasOwn(bot.sessionTitles, path)
				? bot.sessionTitles[path]!
				: (previous?.title ?? null),
		autoTitle: previous?.autoTitle,
		firstMessage: previous?.firstMessage ?? "",
		messageCount: 0,
		size: 0,
		status: "unknown",
		created: previous?.created ?? "",
		modified: previous?.modified ?? "",
	};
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
	const { live, byTab, replaced, closedTitles } = botChatPaths(bot, owners, facts);
	const rows = new Map<string, RowSession>();
	// The index can still list both files, in either order. A previous file is
	// only a fallback until the current row arrives.
	const previous = new Set<string>();
	for (const row of listing.chats) {
		const view = row.viewPath && owners.chats.has(key(row.viewPath)) ? row.viewPath : row.path;
		const replacement = replaced.get(key(view));
		const path = replacement || (row.liveTabId && byTab.get(row.liveTabId)) || view;
		const chat = replacement ? unlistedChat(bot, path, row) : path === row.path ? row : { ...row, path };
		if (botFolderOf(owners, chat, facts.botsRoot) === undefined) continue;
		const id = key(path);
		if (listing.archived.has(path)) continue;
		if (rows.has(id) && (replacement || (!previous.has(id) && !chat.catalogHistory))) continue;
		if (replacement) previous.add(id);
		else previous.delete(id);
		// A previous transcript can still be indexed. Its grouping key must
		// not detach the live tab or replace its title with the old file's.
		const tab = live.get(id);
		if (tab && (byTab.has(tab.id) || replacement)) {
			const newerFile = tab.sessionPath && replaced.has(key(tab.sessionPath)) && !replacement;
			rows.set(id, {
				...chat,
				liveTabId: tab.id,
				title: newerFile ? chat.title || tab.title || null : tab.title || chat.title,
			});
		} else rows.set(id, chat);
	}
	const { archived, available } = listing;
	const home = (row: RowSession) => sameSessionPath(row.path, bot.home, options);
	const all = [...rows.values()].toSorted((a, b) => Number(home(b)) - Number(home(a)) || byCreated(a, b));
	for (const path of [...bot.sessions, ...live.keys()]) {
		const id = key(path);
		const tab = live.get(id);
		if (
			rows.has(id) ||
			replaced.has(id) ||
			sameSessionPath(path, bot.home, options) ||
			archived.has(path) ||
			(tab?.sessionId && archived.has(tab.sessionId)) ||
			(!tab && !isNativeSessionId(path))
		)
			continue;
		const chat = unlistedChat(bot, (tab && byTab.get(tab.id)) ?? tab?.sessionPath ?? path);
		chat.id = tab?.sessionId ?? path;
		chat.title = tab?.title || facts.summaries?.get(path)?.title || chat.title || closedTitles.get(id) || null;
		chat.liveTabId = tab?.id;
		rows.set(id, chat);
		all.push(chat);
	}
	// When the filter misses the bot by name the sidebar draws no nested rows.
	if (!botMatches(bot, query)) return { all, chats: all.filter(row => rowMatches(row, query)), children: new Map() };
	const children = botWorkerChildren(bot, all, available, facts.sessionParents, owners);
	// A worker in its opener's folder can also qualify as a loose chat. Drop only
	// the duplicate in the tree. The flat chat list still needs the row.
	if (!children.size) return { all, chats: all, children };
	const nested = new Set([...children.values()].flat().map(row => row.path));
	return { all, chats: all.filter(row => !nested.has(row.path)), children };
}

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

/** The bots the Bots section lists: none while it is hidden, a paused one only while shown or searched for. */
export function sidebarListedBots(
	bots: readonly Bot[],
	{ shown, hidePaused, query }: { shown: boolean; hidePaused: boolean; query: string },
): Bot[] {
	return shown ? bots.filter(bot => !bot.paused || !hidePaused || query.length > 0) : [];
}

/**
 * Whether the sidebar draws `bot`'s workers under its chats now (`botChatsPlace`, or a filter that finds the bot by
 * name: it lists every bot it finds under Bots, unfolded, and none under its groups). Only then does a worker leave its project: one under a folded bot, a folded
 * section or a bot the filter did not find by name stays in its project, so no session is ever drawn nowhere.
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
