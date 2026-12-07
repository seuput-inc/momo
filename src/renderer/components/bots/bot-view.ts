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
import type { Bot, BotWorker } from "../../../shared/bots";
import type { SessionInfo } from "../../../shared/ipc-types";
import type { ListedItem } from "../../../shared/items-v2";
import { isMomoWorktreeFolder } from "../../../shared/project-origin";
import { type SessionPathMatchOptions, sameSessionPath } from "../../../shared/session-path-match";
import type { SessionSummary } from "../../../shared/session-summary";
import type { SidebarProjectsState } from "../../../shared/sidebar-projects";
import type { RowGroup } from "../../../shared/sidebar-rows";
import { reorderProjects } from "../../lib/project-order";
import { sessionRun } from "../../lib/session-run";
import { sessionHasContent } from "../../lib/session-title";
import { botPageKey } from "./bot-page";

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
	const workers: readonly (Pick<BotWorker, "session"> & Partial<BotWorker>)[] =
		(bot.device ? bot.workerLinks : bot.workers) ?? [];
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
 * The bots in the order the person picked (`manual`: their own order, a bot not in it on top; `smart`: the ones that
 * need the person first, then the most recent; `recent`; `name`), paused ones left out when `hidePaused`.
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
		// A bot the order does not name yet is newer than every one it does: on top, newest first.
		return at === -1 ? -1 - Date.parse(bot.createdAt) / 1e13 : at;
	};
	const factOf = (bot: Bot) => facts.get(botPageKey(bot.id, bot.device));
	const recency = (bot: Bot) => Date.parse(factOf(bot)?.latest ?? bot.createdAt);
	const collator = new Intl.Collator(undefined, { sensitivity: "base" });
	const shown = bots.filter(bot => !(hidePaused && bot.paused));
	const byPlace = (a: Bot, b: Bot) => placed(a) - placed(b);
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
	chats: readonly T[],
	sessions: ReadonlyMap<string, T>,
	parents: Readonly<Record<string, string>> | undefined,
): Map<string, T[]> {
	const shown = new Set(chats.map(chat => chat.path));
	const children = new Map<string, T[]>();
	for (const worker of (bot.device ? bot.workerLinks : bot.workers) ?? []) {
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

/** Both paired sections must agree on which saved rows the bot actually presents (by the host's path rules). */
export function remoteBotTree(
	bot: Bot,
	sessions: readonly SessionInfo[],
	projects: SidebarProjectsState,
	options?: SessionPathMatchOptions,
) {
	const archived = new Set(projects.layout?.archivedSessions);
	const gone = new Set(projects.gone);
	const available = new Map(
		sessions
			.filter(
				row =>
					(!row.device || row.device === bot.device) &&
					!archived.has(row.id) &&
					sessionHasContent(row) &&
					(row.heldOnHost || !gone.has(row.cwd) || !isMomoWorktreeFolder(row.cwd)),
			)
			.map(row => [row.path, row]),
	);
	const owners = botRowOwners([bot], options);
	const home = (row: SessionInfo) => sameSessionPath(row.path, bot.home, options);
	const chats = [...available.values()]
		.filter(row => botFolderOf(owners, row, projects.botsRoot) !== undefined)
		.toSorted((a, b) => Number(home(b)) - Number(home(a)) || Date.parse(b.modified) - Date.parse(a.modified));
	return { chats, children: botWorkerChildren(bot, chats, available, projects.layout?.sessionParents) };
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

export function withoutBotWorkers(groups: RowGroup[], nested: ReadonlySet<string>): RowGroup[] {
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
