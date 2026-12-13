/** Join a host's live work to its openers. A viewer (especially a phone) may hold only the parent tab. */
import type { AgentReviewItem } from "../../shared/agent-control";
import { botFolderOf, botRowOwners } from "../../shared/bot-row-owners";
import type { Bot } from "../../shared/bots";
import type { RemoteOpenedTab, SessionInfo } from "../../shared/ipc-types";
import type { ListedItem } from "../../shared/items-v2";
import { normalizeSessionPathKey, type SessionPathMatchOptions } from "../../shared/session-path-match";
import { type SessionSummary, unsavedSessionKey } from "../../shared/session-summary";
import { botWorkersOf } from "../components/bots/bot-workers";
import { workingAgentCount } from "../components/layout/live-work";
import type { SessionTab } from "../stores/tabs";
import { sessionRun } from "./session-run";

export type WorkRow = Pick<SessionInfo, "path" | "cwd"> &
	Partial<
		Pick<
			SessionInfo,
			"id" | "sessionRef" | "liveRef" | "viewPath" | "ownerTabId" | "openedBySession" | "restoredFamily"
		>
	>;

// Lists are immutable snapshots, often thousands of rows. Share this index across panes, bots and activity pushes.
const indexes = new WeakMap<readonly WorkRow[], { windows?: boolean; rows: Map<string, WorkRow> }>();
function rowIndex(list: readonly WorkRow[], options?: SessionPathMatchOptions) {
	const cached = indexes.get(list);
	if (cached && cached.windows === options?.windows) return cached.rows;
	const rows = new Map<string, WorkRow>();
	for (const row of list) {
		for (const ref of [row.path, row.viewPath, row.sessionRef, row.liveRef, row.ownerTabId, row.id]) {
			if (ref) rows.set(normalizeSessionPathKey(ref, options), row);
		}
	}
	indexes.set(list, { windows: options?.windows, rows });
	return rows;
}

export function itemSessionRefs(item: ListedItem): readonly string[] {
	return "events" in item
		? item.links.filter(link => link.kind === "session").map(link => link.ref)
		: item.sessionLinks;
}

/** Match Home across a live-ref to saved-journal promotion. A side chat keeps just its own descendants. */
export function workHome(
	parent: SessionTab,
	bots: readonly Bot[],
	rows: readonly WorkRow[],
	options?: SessionPathMatchOptions,
) {
	const index = rowIndex(rows, options);
	const key = (ref: string) => {
		const path = normalizeSessionPathKey(ref, options);
		return index.get(path)?.path ?? path;
	};
	const path = parent.sessionPath ?? parent.pendingSessionPath;
	if (!path && parent.botChatId) return bots.find(bot => bot.device === parent.device && bot.id === parent.botChatId);
	return bots.find(
		bot =>
			bot.device === parent.device &&
			bot.home &&
			((path && key(path) === key(bot.home)) || (parent.sessionId && key(parent.sessionId) === key(bot.home))),
	);
}

function workerRunning(
	worker: Pick<SessionTab, "status" | "compacting" | "resuming" | "awaitingInput" | "cutOff" | "needsAccount">,
) {
	return (
		!worker.awaitingInput &&
		!worker.cutOff &&
		!worker.needsAccount &&
		(worker.status === "running" ||
			worker.compacting === true ||
			worker.status === "starting" ||
			worker.status === "restarting" ||
			worker.resuming === true)
	);
}

interface WorkScope {
	/** Omitted for the bot's own indicator, which includes the chats themselves. */
	parent?: SessionTab;
	bot?: Bot;
	items?: readonly ListedItem[];
	rows: readonly WorkRow[];
	summaries: readonly SessionSummary[];
	options?: SessionPathMatchOptions;
	tabs?: readonly SessionTab[];
	reviews?: Readonly<Record<string, readonly AgentReviewItem[]>>;
	remoteOpened?: readonly RemoteOpenedTab[];
	offline?: ReadonlySet<string>;
}

/** Count each working descendant once. Relationships survive idle intermediates, activity never comes from history. */
export function sessionWork({
	parent,
	bot,
	items,
	rows,
	summaries,
	options,
	tabs,
	reviews,
	remoteOpened,
	offline,
}: WorkScope) {
	const host = (parent ? parent.device : bot?.device) ?? "";
	const index = rowIndex(rows, options);
	const normalize = (ref: string) => normalizeSessionPathKey(ref, options);
	const aliases = new Map<string, string>();
	const rowById = new Map<string, WorkRow>();
	const key = (ref: string, device = host) => {
		if (device !== host) return `${device}\0${normalizeSessionPathKey(ref)}`;
		const path = normalize(ref);
		return aliases.get(path) ?? normalize(index.get(path)?.path ?? path);
	};
	// A saved journal, a live host ref and the tab that ran it can all be different names for one session.
	const identify = (refs: (string | undefined)[]) => {
		const names = refs.filter((ref): ref is string => !!ref).map(normalize);
		if (!names.length) return undefined;
		const indexed = names.find(name => index.has(name));
		const id = key(names.find(name => aliases.has(name)) ?? indexed ?? names[0]);
		// The summary can still name tab:<id> when the viewer first supplies the saved path.
		const row = indexed && index.get(indexed);
		if (row) rowById.set(id, row);
		for (const name of names) aliases.set(name, id);
		return id;
	};
	const live = new Map<string, boolean | "connecting">();
	const openers = new Map<string, string>();
	const roots = new Set<string>();
	const workingRosters = new Set<string>();
	const owners = bot && !parent ? botRowOwners([bot], options) : undefined;
	const chats = new Set<string>();
	for (const summary of summaries) {
		const id = identify([
			summary.sessionPath,
			summary.sessionId,
			summary.tabId,
			summary.tabId ? unsavedSessionKey(summary.tabId) : undefined,
		]);
		if (!id) continue;
		const run = sessionRun(summary);
		if (summary.status === "ready" && !run.waiting && workingAgentCount(summary.agents ?? []) > 0)
			workingRosters.add(id);
		const connecting = summary.status === "starting" || summary.status === "restarting";
		live.set(id, connecting ? "connecting" : run.running || workingRosters.has(id));
		if (owners && botFolderOf(owners, { path: summary.sessionPath, cwd: summary.cwd })) chats.add(id);
	}
	// A paired viewer's tab id is local to this window, never a tab id on its host.
	const viewerKey = (tab: SessionTab) => {
		const path = tab.sessionPath ?? tab.pendingSessionPath;
		if ((tab.device ?? "") !== host) return key(path ?? tab.sessionId ?? unsavedSessionKey(tab.id), tab.device ?? "");
		if (!host) return identify([path, tab.sessionId, tab.id, unsavedSessionKey(tab.id)]);
		return path || tab.sessionId ? identify([path, tab.sessionId]) : `viewer\0${tab.id}`;
	};
	const viewers = new Map<string, string>();
	for (const tab of tabs ?? []) {
		if (tab.ghost) continue;
		const id = viewerKey(tab);
		if (!id) continue;
		viewers.set(tab.id, id);
		if (tab.device && offline?.has(tab.device)) live.set(id, false);
		else if (!tab.device || !live.has(id)) {
			// Local tab pushes arrive before the coalesced summary, especially on Stop.
			live.set(id, workerRunning(tab) || (tab.status === "ready" && !tab.awaitingInput && workingRosters.has(id)));
		}
	}
	const root = parent && viewers.get(parent.id);
	if (parent && !root) return 0;
	if (root) {
		roots.add(root);
	} else if (bot) {
		for (const path of [bot.home, bot.chatHome, ...bot.sessions]) if (path) chats.add(key(path));
	}
	for (const tab of tabs ?? []) {
		const id = viewers.get(tab.id);
		if (!id) continue;
		const opener =
			(tab.openedBy && viewers.get(tab.openedBy)) ||
			(tab.openedBySession && key(tab.openedBySession, tab.openedByDevice ?? ""));
		if (opener) openers.set(id, opener);
		for (const item of reviews?.[tab.id] ?? []) {
			const child =
				(!item.foreign && viewers.get(item.tabId)) || key(item.sessionPath ?? item.tabId, item.device ?? "");
			openers.set(child, id);
			if (item.waiting || (item.device && offline?.has(item.device))) live.set(child, false);
			else if (!live.has(child)) live.set(child, item.state === "running");
		}
	}
	for (const remote of remoteOpened ?? []) {
		const device = remote.here ? "" : remote.device;
		const id = key(remote.sessionPath, device);
		openers.set(id, key(remote.openedBySession));
		if (!live.has(id)) live.set(id, !offline?.has(device) && workerRunning(remote));
	}
	if (bot) {
		for (const worker of botWorkersOf(bot)) {
			const device = worker.device ?? host;
			const id = key(worker.session, device);
			const held = worker.tabId && key(worker.tabId, device);
			roots.add(id);
			if (held) roots.add(held);
			if (
				!live.has(id) &&
				!(held && live.has(held)) &&
				worker.state === "working" &&
				worker.live?.phase !== "awaiting_approval" &&
				!(device && offline?.has(device))
			)
				live.set(id, true);
		}
		// A working item supplies an ownership link. It can outlive a worker or wait on a question.
		for (const item of items ?? []) {
			if (item.status !== "working") continue;
			for (const ref of itemSessionRefs(item) ?? []) roots.add(key(ref));
		}
	}
	const belongs = (start: string) => {
		const seen = new Set<string>();
		let id: string | undefined = start;
		while (id && !seen.has(id)) {
			if (roots.has(id)) return true;
			seen.add(id);
			const row: WorkRow | undefined = index.get(id) ?? rowById.get(id);
			// A worker can already be queued while connecting. Booting a chat alone is not a turn.
			const chat = chats.has(id) || (owners && row && botFolderOf(owners, row));
			if (chat && (id !== start || live.get(start) !== "connecting")) return true;
			const opener: string | null | undefined = row?.openedBySession ?? row?.restoredFamily;
			id = openers.get(id) ?? (opener ? key(opener) : undefined);
		}
		return false;
	};
	let count = 0;
	for (const [id, active] of live) if (active && id !== root && belongs(id)) count++;
	return count;
}
