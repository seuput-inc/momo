/**
 * The bot items a session is linked to (`momo_item`'s session link), read from the item's host: the one source of
 * "this worker works on #67". A worker a bot item names is shown by that item's number and title wherever it is
 * listed (the bot's Home, the work rail, the work board, the children at work, the dock's runners) instead of its
 * session's own title, which is the first line of the prompt it was opened with (#71). A session no item names keeps
 * its title.
 */
import { useEffect, useMemo, useState } from "react";
import { type Bot, type BotWorker, linkedWorkerIndex, workerKey } from "../../shared/bots";
import { ITEMS_LINKED_MAX, type ItemsV2Request } from "../../shared/items-v2";
import type { OpenedChildRow } from "../components/layout/work-board/opened-children";
import { type ItemLink, linkedItemTitle, newestItemLink } from "../lib/item-links";
import { botOfFolder, botOfSession, useBotsStore } from "../stores/bots";
import { cachedItemQuery, queryItems } from "../stores/item-query";
import { useTabsStore } from "../stores/tabs";

type LinkRequest = Extract<ItemsV2Request, { action: "itemsLinked" }>;
const NO_LINKS: ItemLink[] = [];

/** `aliases` (a key a link may be stored under → the session it stands for) as a stable hook input; "" when empty. */
export function linkSessionKey(aliases: ReadonlyMap<string, string>): string {
	return aliases.size ? JSON.stringify([...aliases]) : "";
}

function linkRequests(bot: string, aliases: Map<string, string>): LinkRequest[] {
	if (aliases.size <= ITEMS_LINKED_MAX)
		return [{ protocol: 2, action: "itemsLinked", bot, sessions: [...aliases.keys()] }];
	const batches: LinkRequest[] = [];
	const groups = new Map<string, string[]>();
	for (const [key, session] of aliases) {
		const group = groups.get(session);
		if (group) group.push(key);
		else groups.set(session, [key]);
	}
	// A reader matches one session at a time. Keep its tab and path in insertion order in one reply.
	let batch: string[] = [];
	for (const group of groups.values()) {
		if (batch.length + group.length > ITEMS_LINKED_MAX) batch = [];
		for (const key of group) {
			if (batch.length === ITEMS_LINKED_MAX) batch = [];
			if (!batch.length) batches.push({ protocol: 2, action: "itemsLinked", bot, sessions: batch });
			batch.push(key);
		}
	}
	return batches;
}

/**
 * The links of `bot`'s items to the sessions of `sessionKey` (`linkSessionKey`), each under the session its alias
 * stands for. Painted from the last read first, read again whenever the bot's links move.
 */
export function useItemLinks(bot: string | undefined, device: string | undefined, sessionKey: string): ItemLink[] {
	const plan = useMemo(() => {
		if (!bot || !sessionKey) return null;
		const aliases = new Map<string, string>(JSON.parse(sessionKey));
		const requests = linkRequests(bot, aliases);
		const cached = requests.map(r => cachedItemQuery(device ?? null, r)?.links);
		return { bot, device, aliases, requests, cached };
	}, [bot, device, sessionKey]);
	const revision = useBotsStore(s => plan && s.linkRevision(plan.device, plan.bot));
	const online = useBotsStore(s => !device || s.state.remote?.some(host => host.device === device && host.online));
	const [loaded, setLoaded] = useState<{ plan: NonNullable<typeof plan>; links: ItemLink[] }>();
	useEffect(() => {
		if (!plan || !online || revision === null) return;
		let current = true;
		void Promise.all(plan.requests.map(r => queryItems(plan.device ?? null, r))).then(
			replies => {
				if (current) setLoaded({ plan, links: replies.flatMap(reply => reply.links) });
			},
			// A failed refresh is not evidence that the host has no links.
			() => undefined,
		);
		return () => {
			current = false;
		};
	}, [online, plan, revision]);
	return useMemo(() => {
		if (!plan) return NO_LINKS;
		const previous = loaded?.plan.bot === plan.bot && loaded.plan.device === plan.device ? loaded.links : NO_LINKS;
		const raw =
			loaded?.plan === plan
				? loaded.links
				: plan.requests.flatMap(
						(r, i) => plan.cached[i] ?? previous.filter(link => r.sessions.includes(link.session)),
					);
		const links: ItemLink[] = [];
		for (const link of raw) {
			const session = plan.aliases.get(link.session);
			if (session) links.push({ ...link, session });
		}
		return links;
	}, [loaded, plan]);
}

/** Mail keeps the sender's host tab id even when its display title changes. Resolve only on this chat's host. */
export function useMailItemNumber(tabId: string | null, sender: string | undefined): number | undefined {
	const tab = useTabsStore(s => s.tabs.find(entry => entry.id === tabId));
	const bot = useBotsStore(s =>
		tab && sender && sender !== "momo"
			? (botOfSession(s.state.bots, tab.sessionPath ?? tab.pendingSessionPath, tab.device) ??
				botOfFolder(s.state.bots, tab.cwd, tab.device))
			: undefined,
	);
	const worker = (bot?.workers ?? bot?.workerLinks)?.find(row => row.tabId === sender || row.session === sender);
	const number = worker && "itemNumber" in worker ? worker.itemNumber : undefined;
	// A saved report can outlive the worker list. Ask for the exact sender key and any known session alias.
	const session = worker?.session ?? sender;
	const key =
		bot && sender && session && number === undefined
			? linkSessionKey(
					new Map([
						[sender, session],
						[session, session],
					]),
				)
			: "";
	const links = useItemLinks(bot?.id, bot?.device, key);
	return number ?? newestItemLink(links, session)?.number;
}

/**
 * Look up both aliases together, including workers already titled when their archive row is off-page. Each link comes
 * back under its worker's `workerKey`: the host's answer names a bare path, so only the worker that path means asks by
 * it (`linkedWorkerIndex`), and the other computer's session at the same path asks by its tab.
 */
export function useWorkerLinks(
	bot: Bot | undefined,
	workers: readonly BotWorker[] | undefined,
	includeTitled: boolean,
) {
	const all = bot?.workers;
	const sessionKey = useMemo(() => {
		const aliases = new Map<string, string>();
		const meant = linkedWorkerIndex([...(all ?? []), ...(workers ?? [])]);
		for (const worker of workers ?? []) {
			if (!includeTitled && worker.itemNumber !== undefined) continue;
			const key = workerKey(worker);
			if (meant(worker.session).some(named => workerKey(named) === key)) aliases.set(worker.session, key);
			if (worker.tabId) aliases.set(worker.tabId, key);
		}
		return linkSessionKey(aliases);
	}, [all, workers, includeTitled]);
	return useItemLinks(bot?.id, bot?.device, sessionKey);
}

/** The title each of a bot's workers is shown by: its item's, else undefined (the caller keeps the session's). */
export function useWorkerItemTitles(
	bot: Bot | undefined,
	workers: readonly BotWorker[] | undefined,
): (worker: BotWorker) => string | undefined {
	const links = useWorkerLinks(bot, workers, false);
	return useMemo(() => (worker: BotWorker) => linkedItemTitle(links, workerKey(worker)), [links]);
}

/**
 * `rows` (the sessions `tabId`'s agent opened) with each one a bot item names titled by that item. Only a bot's chat
 * has such children; any other session's rows come back as they are.
 */
export function useItemTitledChildren(
	tabId: string | null,
	rows: readonly OpenedChildRow[],
): readonly OpenedChildRow[] {
	const tabs = useTabsStore(state => state.tabs);
	const parent = tabId ? tabs.find(tab => tab.id === tabId) : undefined;
	const device = parent?.device;
	const sessionPath = parent?.sessionPath;
	const cwd = parent?.cwd;
	const botId = useBotsStore(state =>
		rows.length > 0
			? (botOfSession(state.state.bots, sessionPath, device) ?? botOfFolder(state.state.bots, cwd, device))?.id
			: undefined,
	);
	const { sessionKey, sessions } = useMemo(() => {
		const aliases = new Map<string, string>();
		const sessions = new Map<string, string>();
		if (botId)
			for (const row of rows) {
				const on = row.tabId ? (tabs.find(tab => tab.id === row.tabId)?.device ?? row.deviceId) : row.deviceId;
				if (on !== device) continue;
				const session = row.sessionPath || row.key;
				aliases.set(session, session);
				aliases.set(row.key, session);
				sessions.set(row.key, session);
			}
		return { sessionKey: linkSessionKey(aliases), sessions };
	}, [botId, rows, tabs, device]);
	const links = useItemLinks(botId, botId ? device : undefined, sessionKey);
	return useMemo(() => {
		if (links.length === 0) return rows;
		return rows.map(row => {
			const title = linkedItemTitle(links, sessions.get(row.key));
			return title && title !== row.title ? { ...row, title } : row;
		});
	}, [links, rows, sessions]);
}
