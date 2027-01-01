/**
 * What the sidebar, a bot's tab and the palette say of a bot, decided once from its chats' rows and its items (the
 * sidebar's "one source" rule: a bot row reads its chats' summaries, never a second status). After Orca's
 * `shared/bots/bot-row-line.ts:89-167` (the second line), `bot-sidebar-view.ts:26-105` (sort and filter) and
 * `bot-collapsed-preview.ts:24-33` (the folded faces' order), re-implemented on Momo's rows.
 */

import { type Bot, type BotWorker, type BotWorkerLive, linkedWorkerIndex, reviewPassed } from "../../../shared/bots";
import type { ListedItem } from "../../../shared/items-v2";
import { isPathWithin, type SessionPathMatchOptions } from "../../../shared/session-path-match";
import type { SessionSummary } from "../../../shared/session-summary";
import { botChatHome } from "../../lib/bot-session";
import { reorderProjects } from "../../lib/project-order";
import { itemSessionRefs, sessionWork, type WorkRow } from "../../lib/session-work";
import type { HomeWork } from "./bot-home-order";
import { botPageKey } from "./bot-page";
import { type BoardWork, boardWork, displayStatus, isSnoozed } from "./items/item-status";

export { botChatHome };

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
	return (
		item.live === true ||
		("events" in item &&
			item.links.some(link => link.kind === "session" && (link.state === "working" || link.state === "waiting")))
	);
}

/** Whether work of `bots` is being done now, by `items` of theirs or by their workers. */
export function botsLive(bots: readonly Bot[], items: readonly ListedItem[]): boolean {
	return items.some(itemLive) || bots.some(bot => bot.workers?.some(worker => worker.state === "working") === true);
}

/** A done report can belong to an earlier session, including a one-off lookup. */
export function itemWorkerDone(item: ListedItem): boolean {
	if (item.status !== "working" || item.startup || itemLive(item)) return false;
	return (
		item.workerDone === true ||
		("events" in item &&
			item.links.some(link => link.kind === "session" && link.state === "done") &&
			item.events.some(event => event.kind === "worker" && event.state === "done"))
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

/** A standalone worker can have a branch awaiting review before it reaches the item feed. */
export function workerMark(worker: BotWorker | undefined) {
	if (!worker || worker.state === "closed") return undefined;
	if (worker.startup) return worker.startup;
	if (worker.live?.phase === "starting") return "starting";
	if (worker.state === "working") return worker.reviewer ? "reviewing" : "working";
	if (worker.state === "idle" && worker.branch) return "review";
	return undefined;
}

/** Sort and draw the same state. Live work takes precedence over an earlier result.
 * boardWork applies the item's explicit stage separately. */
export function itemWork(
	item: ListedItem,
	{ worker, reviewer }: Pick<ItemWorkers, "worker" | "reviewer">,
	live: boolean | Pick<BotWorkerLive, "phase"> | undefined,
): HomeWork | undefined {
	const mark = workerMark(worker);
	if (mark === "starting" || mark === "queued") return mark;
	if (typeof live === "object" && live.phase === "starting") return "starting";
	if (mark === "reviewing") return mark;
	if (mark === "working") return "running";
	const other = workerMark(reviewer);
	if (other === "starting" || other === "queued") return other;
	if (reviewer?.state === "working") return "reviewing";
	if (item.startup) return item.startup;
	if (live) return "running";
	// A branch can be idle during CI. A finished session alone says nothing about review.
	const idleBranch = mark === "review" && item.workerPresence !== "notStarted" && item.workerPresence !== "missing";
	if ((idleBranch || itemWorkerDone(item)) && reviewPassed(item)) return "merge";
	if (worker?.reviewer || reviewer?.reviewer) return "review";
	return undefined;
}

/** A queued item can still be Planned before it receives its first tab. */
export function listedItemWork(
	item: ListedItem,
	workers: ItemWorkers,
	live: Parameters<typeof itemWork>[2] = itemLive(item),
): HomeWork | undefined {
	if (item.status === "working") return itemWork(item, workers, live);
	if (item.status === "planned" || item.status === "waiting") {
		const mark = workerMark(workers.worker);
		return item.startup ?? (mark === "starting" || mark === "queued" ? mark : undefined);
	}
	return undefined;
}

/** A reviewer can be the assignment itself or another session examining it. */
export function workTarget<W extends BotWorker>(work: HomeWork | undefined, { worker, reviewer }: ItemWorkers<W>) {
	if (work === "reviewing") return worker?.reviewer ? worker : reviewer;
	if (work === "starting" || work === "queued") {
		if (workerMark(worker) === work) return worker;
		if (workerMark(reviewer) === work) return reviewer;
		// An open waiting for its own tab has no action on a previous worker.
		return undefined;
	}
	return worker;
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
	workers: ItemWorkers<W>,
	line: (RowReading & { session?: string }) | undefined,
): ItemRowSession<W> {
	const { several } = workers;
	const target = workTarget(work, workers);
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
export function botWorkCounts(
	items: readonly ListedItem[],
	workers: readonly BotWorker[] = [],
	paused = false,
	now = Date.now(),
) {
	const counts = { working: 0, review: 0, merge: 0, waiting: 0, planned: 0 };
	const details = { starting: 0, queued: 0, reviewing: 0, merge: 0 };
	function count(work: BoardWork | undefined, item?: ListedItem) {
		const status = displayStatus(item?.status ?? "working", work, item && isSnoozed(item, now), !!item && paused);
		if (status === "done" || status === "canceled") return;
		counts[status]++;
		if (work && work !== "review" && work !== "running" && work !== "done") details[work]++;
	}
	const findWorker = workers.length ? itemWorkerIndex(workers) : undefined;
	const linkedTo = linkedWorkerIndex(workers);
	const linked = new Set<BotWorker>();
	for (const item of items) {
		const refs = findWorker ? itemSessionRefs(item) : [];
		for (const ref of refs) for (const worker of linkedTo(ref, item.id)) linked.add(worker);
		if (item.status === "done" && item.landing === "pending") {
			count("merge", item);
			continue;
		}
		if (item.closedAt || item.status === "done" || item.status === "canceled") continue;
		const found = findWorker?.(item, refs) ?? NO_ITEM_WORKERS;
		for (const guest of found.guests) linked.add(guest);
		count(boardWork(item, listedItemWork(item, found)), item);
	}
	for (const worker of workers) {
		if (worker.itemId || worker.itemNumber || linked.has(worker)) continue;
		const mark = workerMark(worker);
		if (mark) count(mark === "working" ? "running" : mark);
	}
	return { counts, details };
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
 * The person's order after dragging the row keyed `active` onto `over`'s place among the rows as shown (`keys`, top
 * first); null when either is not shown or nothing moves.
 */
export function reorderKeys(keys: readonly string[], active: string, over: string): string[] | null {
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

/** A free name: `name`, else `name 2`, `name 3`… (Orca's `freeBotName`). */
export function freeBotName(name: string, bots: readonly Bot[]): string {
	const taken = new Set(bots.map(bot => bot.name.toLocaleLowerCase()));
	if (!taken.has(name.toLocaleLowerCase())) return name;
	for (let n = 2; ; n++) if (!taken.has(`${name} ${n}`.toLocaleLowerCase())) return `${name} ${n}`;
}
