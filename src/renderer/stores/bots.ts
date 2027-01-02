/** The v2 feed owns each device's open rows. Commands never install an unversioned item snapshot over it. */
import { create } from "zustand";
import type { Bot, BotsRequest, BotsState, ItemChangeRequest } from "../../shared/bots";
import type { ListedBotsState, ListedItem } from "../../shared/items-v2";
import { isNativeSessionId } from "../../shared/native-session";
import { type SessionPathMatchOptions, sameSessionPath } from "../../shared/session-path-match";
import { registeredBotPath } from "../lib/bot-session";
import { translate } from "../lib/i18n";
import { roomBots, roomByKey, roomKey } from "../lib/rooms";
import { webRuntime } from "../web/runtime";
import { cachedHosts, cacheHosts, type HostInfo, ItemFeed } from "./item-feed";
import { sessionPathOptionsForDevice, useRemoteStore } from "./remote";
import { useSidebarPrefs } from "./sidebar-prefs";
import { type SessionTab, tabSessionPath, useTabsStore } from "./tabs";
import { toast } from "./toast";

const EMPTY: ListedBotsState = { bots: [], items: [] };
const sources = new Map<string | null, ItemFeed>();
let hosts = new Map(cachedHosts().map(h => [h.device, { ...h, online: false }]));
let mirrored: HostInfo[] = [];
let revision = 0;
function source(device: string | null) {
	let feed = sources.get(device);
	if (!feed) {
		feed = new ItemFeed(device);
		sources.set(device, feed);
	}
	return feed;
}
for (const device of [null, ...hosts.keys()]) source(device).restore(++revision);

function listedRooms() {
	let rooms = source(null).rooms;
	for (const device of hosts.keys()) {
		const remote = source(device).rooms;
		if (remote?.length) rooms = [...(rooms ?? []), ...remote];
	}
	return rooms;
}

function listedSources(): ListedBotsState {
	const state: ListedBotsState = { items: [], bots: [], rooms: listedRooms() };
	for (const device of [null, ...hosts.keys()]) {
		const feed = source(device);
		feed.globalSlots.clear();
		for (const row of feed.rows) {
			feed.globalSlots.set(row.id, state.items.length);
			state.items.push(row);
		}
		for (const bot of feed.bots) state.bots.push(bot);
		if (device) {
			state.remote ??= [];
			state.remote.push({ ...hosts.get(device)!, bots: feed.bots, items: feed.rows });
		}
	}
	return state;
}

export function itemCounts(device: string | undefined, bot: string) {
	return sources.get(device ?? null)?.counts[bot];
}

export function listedItem(state: ListedBotsState, device: string | undefined, id: string): ListedItem | undefined {
	const slot = sources.get(device ?? null)?.globalSlots.get(id);
	if (slot !== undefined) {
		const row = state.items[slot];
		if (row?.id === id && row.device === device) return row;
	}
	// Directly supplied (v1) lists have no feed index.
	return state === indexed ? undefined : state.items.find(row => row.id === id && row.device === device);
}

const NO_ROWS: readonly ListedItem[] = [];
export function listedBotItems(state: ListedBotsState, device: string | undefined, bot: string): readonly ListedItem[] {
	if (state !== indexed) return state.items.filter(row => row.device === device && row.bot === bot);
	return sources.get(device ?? null)?.byBot.get(bot)?.rows ?? NO_ROWS;
}

export function listedItemByNumber(state: ListedBotsState, device: string | undefined, bot: string, number: number) {
	if (state !== indexed)
		return state.items.find(row => row.device === device && row.bot === bot && row.number === number);
	const group = sources.get(device ?? null)?.byBot.get(bot);
	const slot = group?.slots.get(number);
	return slot === undefined ? undefined : group?.rows[slot];
}

let indexed = listedSources();
export const itemEpoch = (device: string | null) => sources.get(device)?.epoch;
type CommandResult = Pick<
	BotsState,
	"madeRoom" | "roomModelNotSet" | "deleteChanged" | "deleted" | "refused" | "itemBatchResult"
> &
	Partial<Pick<ListedBotsState, "bots" | "remote">>;
type StoreRequest =
	Exclude<BotsRequest, { action: ItemChangeRequest["action"] }> | (ItemChangeRequest & { device: string | null });

interface BotsStore {
	/** This computer's bots, items and groups, then each paired host's (tagged `device`). */
	state: ListedBotsState;
	/** A live read or push arrived this run (until then `state` is the last run's). */
	live: boolean;
	/** The last run's list was read back at launch, so a list with no bot in it means there was none then. */
	known: boolean;
	hostLive: (device?: string) => boolean;
	/** Applies the owner's change; the state after it is kept. Rejects with the core's reason. */
	command: (request: StoreRequest) => Promise<CommandResult>;
	itemRevision: (device: string | undefined, bot: string) => number;
	linkRevision: (device: string | undefined, bot: string) => number;
	reset: () => void;
}

/** The state the views list: this computer's bots and items, then each paired host's, tagged with its device. */
export function listedBots(state: BotsState): BotsState {
	const remote = state.remote ?? [];
	if (remote.length === 0) return state;
	return {
		...state,
		bots: [...state.bots, ...remote.flatMap(host => host.bots.map(bot => ({ ...bot, device: host.device })))],
		items: [...state.items, ...remote.flatMap(host => host.items.map(item => ({ ...item, device: host.device })))],
	};
}

function commandDevice(state: ListedBotsState, request: BotsRequest) {
	if ("device" in request || ofRoom(request)) return request.device;
	return "id" in request ? state.bots.find(bot => bot.id === request.id)?.device : undefined;
}

/** The offline host a change to a paired host's bot or item would go to (its name), else null. */
function offlineOwner(state: ListedBotsState, request: BotsRequest): string | null {
	if (
		(request.action === "item" || request.action === "itemBatch" || request.action === "itemsOpened") &&
		request.device !== undefined
	) {
		if (!request.device) return null;
		const host = state.remote?.find(known => known.device === request.device);
		return host?.online ? null : (host?.name ?? request.device);
	}
	const device = commandDevice(state, request);
	const host = device ? state.remote?.find(known => known.device === device) : undefined;
	return host && !host.online ? host.name : null;
}

const ROOM_ACTIONS = [
	"roomUpdate",
	"roomDelete",
	"roomPost",
	"roomStop",
	"roomRetry",
	"roomSeen",
	"roomModel",
] as const;
/** A change to a group there is: it names the computer that keeps it, and its id is no bot's. */
const ofRoom = (request: BotsRequest): request is Extract<BotsRequest, { action: (typeof ROOM_ACTIONS)[number] }> =>
	(ROOM_ACTIONS as readonly string[]).includes(request.action);

export const useBotsStore = create<BotsStore>()((set, get) => ({
	state: indexed,
	live: false,
	known: itemEpoch(null) !== undefined,
	hostLive: device => (device ? Boolean(hosts.get(device)?.online && sources.get(device)?.ready) : get().live),
	itemRevision: (device, bot) => sources.get(device ?? null)?.revisions.get(bot) ?? 0,
	linkRevision: (device, bot) => sources.get(device ?? null)?.linkRevisions.get(bot) ?? 0,
	command: async request => {
		const offline = offlineOwner(get().state, request);
		if (offline)
			throw new Error(
				translate(ofRoom(request) ? "bots.groups.away" : "bots.remote.offlineChange", { device: offline }),
			);
		if (request.action === "item" || request.action === "itemBatch" || request.action === "itemsOpened") {
			const { device, ...change } = request;
			return window.omp.bots.itemChange(device, change);
		}
		if (request.action === "get") {
			await readFeed(null, true);
			return get().state;
		}
		// The command may remove its own routing row. Resolve its host and bot record before dispatch.
		const device = commandDevice(get().state, request);
		if (request.action === "roomSeen") {
			const host = device ?? null;
			const feed = source(host);
			if (feed.roomSeenDelta) await window.omp.bots.roomSeen(request);
			else await window.omp.bots.command(request);
			// A push can beat the acknowledgement. Otherwise read from our version, including on legacy hosts.
			if (!feed.rooms?.some(room => room.id === request.id && (room.ownerSeen ?? 0) >= request.seq))
				await readFeed(host, false).catch(() => retryLater(host));
			return {};
		}
		const deletedBot =
			request.action === "delete"
				? get().state.bots.find(bot => bot.id === request.id && bot.device === (device ?? undefined))
				: undefined;
		const reply = await window.omp.bots.command(request);
		if (request.action === "delete" && (deletedBot || request.device !== undefined) && !reply.deleteChanged) {
			// Only what the bot's computer confirmed it removed: a chat moved elsewhere or opened since stays.
			if (reply.deleted?.length)
				await useTabsStore.getState().pruneDeletedBotTabs({
					id: request.id,
					device: device ?? undefined,
					deleted: reply.deleted,
				});
			if (deletedBot && !device && request.expected.deleteFolder === deletedBot.folder)
				useSidebarPrefs.getState().forgetWorkspace(deletedBot.folder);
		}
		// A lost follow-up read does not undo the owner's confirmed write; it is read again later.
		// A new group is on the computer its reply names.
		const changed = reply.madeRoom ? reply.madeRoom.device : device;
		const refresh = (host: string | null) => readFeed(host, true).catch(() => retryLater(host));
		if (request.action === "roomModel") {
			// Each member's own feed carries its accepted model and level. A push may arrive after this reply.
			const { rooms, bots } = get().state;
			const room = roomByKey(rooms, roomKey(request));
			const targets = new Set([changed ?? null]);
			if (room) {
				for (const member of roomBots(room, bots)) {
					if (!member.device || hosts.get(member.device)?.online) targets.add(member.device ?? null);
				}
			}
			await Promise.all(Array.from(targets, refresh));
		} else await refresh(changed ?? null);
		return reply;
	},
	reset: () => set({ state: EMPTY, live: false, known: false }),
}));

interface FeedRead {
	again: boolean;
	seed: boolean;
	notice?: string;
	promise: Promise<void>;
}
const reads = new Map<string | null, FeedRead>();
let stop: (() => void) | undefined;

// The core sends changes only after a viewer's first successful read. A full read also
// restores that subscription after a gap in the shell's push stream.
const localSeeds = new Set<() => void>();
export function onLocalBotFeedSeed(listener: () => void): () => void {
	localSeeds.add(listener);
	return () => localSeeds.delete(listener);
}

/** A failed read is tried again after this, doubling per failure in a row up to `RETRY_MAX_MS`. */
const RETRY_FIRST_MS = 500;
const RETRY_MAX_MS = 30_000;
const retries = new Map<string | null, { timer?: ReturnType<typeof setTimeout>; failures: number; seed: boolean }>();

/**
 * Reads a feed and, when the read fails, reads it again later (#139). A read refused at launch (the core's port not
 * bound yet, the control service starting) is otherwise never repeated: main forwards a feed's changes only to a
 * window whose read of it succeeded, so no push ever comes, and the sidebar keeps the paired hosts' bots, whose links
 * come up later and read them again, without this computer's own.
 */
function load(device: string | null, force: boolean, notice?: string): void {
	void readFeed(device, force, notice).then(
		() => cancelRetry(device),
		() => retryLater(device, force),
	);
}

function retryLater(device: string | null, force = false): void {
	// Only while subscribed, and a paired host's feed only while its link is up (its link coming up reads it).
	if (!stop || (device !== null && !hosts.get(device)?.online)) return;
	const retry = retries.get(device) ?? { failures: 0, seed: false };
	retry.seed ||= force;
	retries.set(device, retry);
	if (retry.timer) return;
	const delay = Math.min(RETRY_MAX_MS, RETRY_FIRST_MS * 2 ** retry.failures);
	retry.failures++;
	retry.timer = setTimeout(() => {
		retry.timer = undefined;
		const seed = retry.seed;
		retry.seed = false;
		load(device, seed);
	}, delay);
}

function cancelRetry(device?: string | null): void {
	for (const [key, retry] of retries)
		if (device === undefined || key === device) {
			clearTimeout(retry.timer);
			retries.delete(key);
		}
}

function publish(sameLists = false) {
	indexed = sameLists ? { ...indexed, rooms: listedRooms() } : listedSources();
	useBotsStore.setState({ state: indexed });
}

/** A closed tab has no status stream. Follow only paths confirmed by both snapshots of its own host. */
function moveClosedBotTabs(previous: Bot[], current: Bot[], device: string | undefined) {
	const { closedTabs } = useTabsStore.getState();
	if (!closedTabs.length || !previous.length) return;
	const options = sessionPathOptionsForDevice(device);
	let changed = false;
	const next = closedTabs.map(entry => {
		if (entry.device !== device) return entry;
		const old = previous.find(
			bot =>
				sameSessionPath(entry.cwd.normalize("NFC"), bot.folder.normalize("NFC"), options) &&
				registeredBotPath(bot, entry.sessionPath, options),
		);
		const bot = old && current.find(candidate => candidate.id === old.id);
		if (!bot || entry.cwd === bot.folder) return entry;
		const sessionPath = registeredBotPath(bot, entry.sessionPath, options);
		if (
			!sessionPath ||
			(sessionPath !== entry.sessionPath && (isNativeSessionId(sessionPath) || isNativeSessionId(entry.sessionPath)))
		)
			return entry;
		const handle = entry.resumeHandle;
		changed = true;
		return {
			...entry,
			cwd: bot.folder,
			sessionPath,
			...(handle && typeof handle === "object" && "cwd" in handle
				? { resumeHandle: { ...handle, cwd: bot.folder } }
				: {}),
		};
	});
	if (changed) useTabsStore.setState({ closedTabs: next });
}

function readFeed(device: string | null, force: boolean, notice?: string): Promise<void> {
	const prior = reads.get(device);
	if (prior) {
		// A pending manual read stays independent. Successive pushes use only the latest notice.
		if (!prior.again || prior.notice) prior.notice = notice;
		prior.again = true;
		prior.seed ||= force;
		return prior.promise;
	}
	const read: FeedRead = { again: false, seed: force, notice, promise: Promise.resolve() };
	reads.set(device, read);
	read.promise = (async () => {
		const feed = source(device);
		try {
			do {
				read.again = false;
				const since = read.seed ? undefined : feed.version;
				const automatic = device && since && !since.startsWith("v1:") && read.notice;
				read.notice = undefined;
				read.seed = false;
				try {
					const request = {
						protocol: 2,
						action: "itemsFeed",
						...(since && { since, ...(feed.roomSeenDelta && { roomSeenDelta: true as const }) }),
					} as const;
					const next = await (automatic
						? window.omp.bots.itemsV2(device, request, automatic)
						: window.omp.bots.itemsV2(device, request));
					if (reads.get(device) !== read) return;
					if (read.again) {
						if (!since) read.seed = true;
						continue;
					}
					const previous = feed.version?.match(/^(.+)\.(\d+)$/);
					const incoming = next.version.match(/^(.+)\.(\d+)$/);
					// An offline mirror may still be behind the live feed that this window holds.
					if (previous && incoming && previous[1] === incoming[1] && Number(previous[2]) > Number(incoming[2]))
						return;
					if (next.kind === "seed") {
						const previousBots = feed.bots;
						const { sameLists } = feed.seed(next, ++revision, true);
						let hostsChanged = false;
						if (!sameLists) moveClosedBotTabs(previousBots, feed.bots, device ?? undefined);
						if (device === null) {
							mirrored = next.remote ?? [];
							hostsChanged = discover(false);
						}
						publish(sameLists && !hostsChanged);
						if (device === null && !since) for (const listener of localSeeds) listener();
					} else if (
						!since ||
						next.base !== since ||
						next.base !== feed.version ||
						previous?.[1] !== incoming?.[1]
					) {
						if (!since) throw new Error("An item seed is required");
						read.again = read.seed = true;
						continue;
					} else if (
						next.version !== since ||
						next.set.length ||
						next.remove.length ||
						Object.keys(next.counts).length
					) {
						const rooms = feed.rooms;
						const { structure, facts, inbox, drift } = feed.delta(next, indexed, ++revision);
						if (drift) {
							read.again = read.seed = true;
							continue;
						}
						if (structure) publish();
						else {
							if (rooms !== feed.rooms) indexed = { ...indexed, rooms: listedRooms() };
							else if (facts || inbox) indexed = { ...indexed };
							useBotsStore.setState({ state: indexed });
						}
					}
					if (!feed.ready && (device === null || hosts.get(device)?.online)) {
						feed.ready = true;
						useBotsStore.setState(device === null ? { live: true } : {});
					}
				} catch (error) {
					if (since && error instanceof Error && error.message.includes("Item feed base mismatch"))
						read.again = read.seed = true;
					if (!read.again) throw error;
				}
			} while (read.again && reads.get(device) === read);
		} finally {
			if (reads.get(device) === read) reads.delete(device);
		}
	})();
	return read.promise;
}

function discover(notify = true) {
	const peers = useRemoteStore.getState().state?.hosts;
	const next = new Map(mirrored.map(h => [h.device, h]));
	if (!peers || !source(null).version) for (const [device, h] of hosts) if (!next.has(device)) next.set(device, h);
	for (const peer of peers ?? [])
		next.set(peer.deviceId, { device: peer.deviceId, name: peer.name, online: peer.state === "online" });
	const order = hosts.keys();
	let changed = next.size !== hosts.size;
	const fetch: [string, boolean][] = [];
	for (const [device, h] of next) {
		const old = hosts.get(device);
		if (order.next().value !== device || !old || h.online !== old.online || h.name !== old.name) changed = true;
		const feed = source(device);
		const cameOnline = Boolean(old && h.online && !old.online);
		if (old && h.online !== old.online) {
			feed.ready = false;
			reads.delete(device);
		}
		if (!old || cameOnline || (!feed.version && !reads.has(device))) fetch.push([device, cameOnline]);
	}
	for (const device of hosts.keys())
		if (!next.has(device)) {
			sources.delete(device);
			reads.delete(device);
			cancelRetry(device);
		}
	hosts = next;
	if (changed) {
		cacheHosts([...hosts.values()]);
		if (notify) publish();
	}
	for (const [device, reseed] of fetch) load(device, reseed);
	return changed;
}

export function ensureBots(): void {
	if (stop || typeof window === "undefined" || !window.omp?.bots?.itemsV2) return;
	const off = window.omp.bots.onItemsV2Changed(({ device, reseed, notice }) => {
		if (!device || hosts.has(device)) load(device, reseed, notice);
	});
	const offPeers = useRemoteStore.subscribe((next, prev) => {
		if (next.state?.hosts !== prev.state?.hosts) discover();
	});
	const offLink = webRuntime()?.onConnectionState(state => {
		if (state === "open") for (const device of [null, ...hosts.keys()]) load(device, true);
	});
	// Coming back to the window reads again every online feed (this computer's and every online paired host's) from its
	// version (#183, #233): a change made elsewhere (a paired device's `host.bots.command`, the `momo` CLI, an agent's
	// `momo_bot`, or a paired host whose push registration was dropped) reaches this window only as a push, and a lost
	// push would otherwise freeze open items until restart.
	const wake = () => {
		if (typeof document !== "undefined" && document.visibilityState === "hidden") return;
		for (const device of [null, ...hosts.keys()])
			if (device === null || hosts.get(device)?.online) load(device, false);
	};
	const listen = typeof window.addEventListener === "function" && typeof document !== "undefined";
	if (listen) {
		window.addEventListener("focus", wake);
		document.addEventListener("visibilitychange", wake);
	}
	stop = () => {
		off();
		offPeers();
		offLink?.();
		if (listen) {
			window.removeEventListener("focus", wake);
			document.removeEventListener("visibilitychange", wake);
		}
		cancelRetry();
	};
	discover();
	load(null, true);
}

/**
 * Pushes were lost (the shell's push stream reset, a resumed link): every online feed fetches a full authoritative
 * seed (#183, #233). Only the window that made a change reads its result itself; every other change reaches the lists
 * as a push, so after a gap a closed item could otherwise remain stuck open or a new bot stay missing.
 */
export function reloadBotFeeds(): void {
	if (!stop) return;
	for (const device of [null, ...hosts.keys()]) if (device === null || hosts.get(device)?.online) load(device, true);
}

/** Re-reads one host's feed (a delta when `force` is false, a full seed when true) once the feeds are subscribed. */
export function syncBotFeed(device: string | null, force = false): void {
	if (!stop) return;
	if (device === null || hosts.get(device)?.online) load(device, force);
}

/** A bot may have edited its soul without an item change. */
export function refreshBots(): void {
	if (!stop) return ensureBots();
	for (const device of [null, ...hosts.keys()]) load(device, true);
}

export function resetBotsForTest(): void {
	stop?.();
	stop = undefined;
	cancelRetry();
	reads.clear();
	sources.clear();
	hosts.clear();
	mirrored = [];
	indexed = EMPTY;
	useBotsStore.getState().reset();
}

/** The bot whose chats run in `cwd` on `device` (absent = this computer). */
export function botOfFolder(
	bots: readonly Bot[],
	cwd: string | undefined | null,
	device?: string,
	options?: SessionPathMatchOptions,
): Bot | undefined {
	return cwd ? bots.find(bot => bot.device === device && sameSessionPath(bot.folder, cwd, options)) : undefined;
}

/** The bot named `name` (any case) on `device` (absent = this computer): a transcript's bot is its host's. */
export function botNamed(bots: readonly Bot[], name: string, device?: string): Bot | undefined {
	const wanted = name.toLowerCase();
	return bots.find(bot => bot.device === device && bot.name.toLowerCase() === wanted);
}

/** Whether `session` is one of `bot`'s registered chat paths (`home`, `chatHome`, or `sessions`). */
export function isRegisteredBotSession(
	bot: Pick<Bot, "home" | "chatHome" | "sessions" | "sessionAliases">,
	session: string | undefined | null,
	options?: SessionPathMatchOptions,
): boolean {
	return Boolean(session && registeredBotPath(bot, session, options));
}

/** The bot `session` (a session file on `device`, absent = this computer) is a chat of. */
export function botOfSession(
	bots: readonly Bot[],
	session: string | undefined | null,
	device?: string,
	options?: SessionPathMatchOptions,
): Bot | undefined {
	return session
		? bots.find(bot => bot.device === device && isRegisteredBotSession(bot, session, options))
		: undefined;
}

/** Prefer the host's dedicated lane id. A worker can share the folder without being a bot chat. */
export function botOfTab(
	tab: SessionTab | undefined,
	bots: readonly Bot[],
	match: "chat" | "chat-or-folder" = "chat-or-folder",
): Bot | undefined {
	if (!tab) return;
	if (tab.botChatId) return bots.find(bot => bot.id === tab.botChatId && bot.device === tab.device);
	const options = sessionPathOptionsForDevice(tab.device);
	return (
		botOfSession(bots, tabSessionPath(tab), tab.device, options) ??
		(match === "chat" ? undefined : botOfFolder(bots, tab.cwd, tab.device, options))
	);
}

export function isBotTab(tab: SessionTab | undefined, bots: readonly Bot[]): boolean {
	return Boolean(tab?.botChatId || botOfTab(tab, bots));
}

export function useIsBotTab(tabId?: string | null): boolean {
	const tab = useTabsStore(s => s.tabs.find(t => t.id === (tabId ?? s.activeTabId)));
	return useBotsStore(s => isBotTab(tab, s.state.bots));
}

export function isBotTabNow(tabId?: string | null): boolean {
	const { tabs, activeTabId } = useTabsStore.getState();
	return isBotTab(
		tabs.find(tab => tab.id === (tabId ?? activeTabId)),
		useBotsStore.getState().state.bots,
	);
}

/** These session commands start a new conversation in the current folder. */
export function createsBotChat(command: string): boolean {
	return ["new", "branch", "fork", "handoff", "import"].includes(command);
}

/** Give keyboard and native menu users the same explanation as a blocked command. */
export function blockNewBotChat(tabId?: string | null): boolean {
	if (!isBotTabNow(tabId)) return false;
	toast({ variant: "warning", message: translate("bots.homeOnly") });
	return true;
}
