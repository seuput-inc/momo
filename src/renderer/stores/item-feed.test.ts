// The transport doubles resolve in microtasks. One turn (settleFeed) drains the local read, peer reads
// and any recovery seed before checking the published state.
import { setImmediate as settleFeed } from "node:timers/promises";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Bot, ItemsV2Change, Room } from "../../shared/bots";
import type { ItemSummary, ItemsV2Reply, ItemsV2Request } from "../../shared/items-v2";

const at = "2026-11-28T00:00:00Z";
const bot: Bot = {
	id: "b",
	name: "Courier",
	folder: "/courier",
	home: null,
	sessions: [],
	paused: false,
	model: null,
	autoApprove: false,
	reach: [],
	staleDays: null,
	createdAt: at,
};
const row = (number: number): ItemSummary => ({
	id: `row-${number}`,
	number,
	bot: bot.id,
	session: "/chat",
	title: `Summary ${number}`,
	status: "working",
	createdAt: at,
	updatedAt: at,
	version: 1,
	touched: 1,
	askedAt: null,
	sessionLinks: [],
	lastEvent: 1,
	othersLast: 1,
});
type Feed = ItemsV2Reply<Extract<ItemsV2Request, { action: "itemsFeed" }>>;
const seed = (open: ItemSummary[], version = "local.1"): Extract<Feed, { kind: "seed" }> => ({
	protocol: 2,
	kind: "seed",
	version,
	bots: [bot],
	open,
	counts: { b: { openCount: open.length, closedTotal: 0, archiveRevision: 1 } },
});

function fixture() {
	const stored = new Map<string, string>();
	const storage = {
		get length() {
			return stored.size;
		},
		key: (i: number) => [...stored.keys()][i] ?? null,
		getItem: vi.fn((key: string) => stored.get(key) ?? null),
		removeItem: (key: string) => stored.delete(key),
		setItem: vi.fn((key: string, value: string) => stored.set(key, value)),
	};
	vi.stubGlobal("localStorage", storage);
	let changed: (value: ItemsV2Change) => void = () => {
		throw new Error("No feed subscriber");
	};
	const itemsV2 = vi.fn<(device: string | null, request: ItemsV2Request, notice?: string) => Promise<unknown>>();
	const itemChange = vi.fn().mockResolvedValue({});
	const roomSeen = vi.fn().mockResolvedValue({ roomSeen: { id: "r1", seq: 200 } });
	const legacy = vi.fn<() => Promise<unknown>>(() => {
		throw new Error("v1 read or subscription");
	});
	vi.stubGlobal("window", {
		omp: {
			bots: {
				command: legacy,
				onState: legacy,
				itemChange,
				roomSeen,
				itemsV2,
				onItemsV2Changed: (listener: typeof changed) => {
					changed = listener;
					return () => {};
				},
			},
		},
	});
	return {
		storage,
		itemsV2,
		itemChange,
		roomSeen,
		legacy,
		change: (device: string | null, reseed = false, notice?: string) => changed({ device, reseed, notice }),
	};
}
// A fresh module graph models opening a renderer against the same origin's stored pages.
afterEach(() => {
	vi.unstubAllGlobals();
	vi.resetModules();
});

it("restores a bot and its valid aliases even when one cached entry is malformed (#881)", async () => {
	const f = fixture();
	const registered = {
		...bot,
		sessions: ["thread_current"],
		sessionAliases: { thread_old: "thread_current", broken: 7, other: null, blank: "" },
	};
	f.itemsV2.mockResolvedValueOnce({ ...seed([]), bots: [registered] });
	const { ensureBots } = await import("./bots");
	const { snapshots } = await import("../lib/snapshot-cache");
	ensureBots();
	await settleFeed();
	snapshots().flush();
	vi.resetModules();
	const restored = (await import("./bots")).useBotsStore.getState().state.bots;
	expect(restored.map(entry => [entry.id, entry.sessionAliases])).toEqual([
		[bot.id, { thread_old: "thread_current" }],
	]);
});

it("knows at launch that the last run had no bot, and nothing when there is no kept list (#1040)", async () => {
	const f = fixture();
	f.itemsV2.mockResolvedValueOnce({ ...seed([]), bots: [], counts: {} });
	const { ensureBots, useBotsStore } = await import("./bots");
	expect(useBotsStore.getState().known).toBe(false);
	const { snapshots } = await import("../lib/snapshot-cache");
	ensureBots();
	await settleFeed();
	snapshots().flush();
	vi.resetModules();
	const restored = (await import("./bots")).useBotsStore.getState();
	expect({ bots: restored.state.bots, known: restored.known, live: restored.live }).toEqual({
		bots: [],
		known: true,
		live: false,
	});
});

it("changes one scoped summary, without reading history, copying the list, or writing unrelated rows", async () => {
	const f = fixture();
	const all = Array.from({ length: 70 }, (_, i) => row(i + 1));
	f.itemsV2.mockResolvedValueOnce(seed(all));
	const { ensureBots, useBotsStore, listedItem, listedItemByNumber } = await import("./bots");
	// The launch cache is written in idle batches; the page going (here, the test) writes what is queued.
	const { snapshots } = await import("../lib/snapshot-cache");
	ensureBots();
	await settleFeed();
	expect(useBotsStore.getState().live).toBe(true);
	snapshots().flush();
	const before = useBotsStore.getState().state;
	const other = listedItem(before, undefined, "row-70");
	f.storage.getItem.mockClear();
	f.storage.setItem.mockClear();
	f.itemsV2.mockResolvedValueOnce({
		protocol: 2,
		kind: "delta",
		base: "local.1",
		version: "local.2",
		set: [{ ...all[0], lastEvent: 2, version: 2 }],
		remove: [],
		counts: {},
	});
	f.change(null);
	await settleFeed();
	expect(f.storage.getItem).not.toHaveBeenCalled();
	snapshots().flush();
	expect(listedItemByNumber(useBotsStore.getState().state, undefined, "b", 1)?.version).toBe(2);
	const after = useBotsStore.getState().state;
	expect(after.items).toBe(before.items);
	expect(listedItem(after, undefined, "row-70")).toBe(other);
	expect(after.items[0]).not.toHaveProperty("events");
	expect(f.itemsV2.mock.calls).toEqual([
		[null, { protocol: 2, action: "itemsFeed" }],
		[null, { protocol: 2, action: "itemsFeed", since: "local.1" }],
	]);
	// Only the idle flush checks the patch and head against storage. The unchanged head stays newest for free.
	const head = "omp.snap.1.panel.local.items.v2";
	const patch = `${head}%3Alocal.1%3Arow-1`;
	expect(f.storage.getItem.mock.calls.map(([key]) => key)).toEqual([patch, head]);
	expect(f.storage.setItem.mock.calls.map(([key]) => key)).toEqual([patch, "omp.snap.1.index"]);
	expect(f.storage.setItem.mock.calls.some(([, value]) => value.includes("Summary 1"))).toBe(true);
	expect(f.storage.setItem.mock.calls.some(([, value]) => value.includes("Summary 70"))).toBe(false);
	expect(f.legacy).not.toHaveBeenCalled();
	vi.resetModules();
	const restored = (await import("./bots")).useBotsStore.getState();
	expect(restored.live).toBe(false);
	expect(restored.state.items[0]).toMatchObject({ id: "row-1", version: 2 });
	expect(restored.state.items).toHaveLength(70);
});

it("writes a hundred changed rows to the launch cache in one batch with one index write, after the push", async () => {
	const f = fixture();
	const page = new EventTarget();
	const omp = (window as unknown as { omp: unknown }).omp;
	vi.stubGlobal("window", Object.assign(page, { omp }));
	const index = "omp.snap.1.index";
	const all = Array.from({ length: 100 }, (_, i) => row(i + 1));
	f.itemsV2.mockResolvedValueOnce(seed(all));
	const { ensureBots, useBotsStore } = await import("./bots");
	ensureBots();
	await settleFeed();
	expect(useBotsStore.getState().live).toBe(true);
	page.dispatchEvent(new Event("pagehide"));
	f.storage.setItem.mockClear();
	f.itemsV2.mockResolvedValueOnce({
		protocol: 2,
		kind: "delta",
		base: "local.1",
		version: "local.2",
		set: all.map(item => ({ ...item, title: `Changed ${item.number}`, version: 2 })),
		remove: [],
		counts: {},
	});
	f.change(null);
	await settleFeed();
	expect(useBotsStore.getState().state.items.every(item => item.version === 2)).toBe(true);
	// Applying the push writes nothing: the rows go in one batch in an idle moment, or before the page goes.
	expect(f.storage.setItem).not.toHaveBeenCalled();
	page.dispatchEvent(new Event("pagehide"));
	expect(f.storage.setItem.mock.calls.filter(([key]) => key === index)).toHaveLength(1);
	// More changed rows than patches are worth: the open rows are written again (two pages and the head), not 100 rows.
	expect(f.storage.setItem).toHaveBeenCalledTimes(4);
	vi.resetModules();
	const restored = (await import("./bots")).useBotsStore.getState();
	expect(restored.live).toBe(false);
	expect(restored.state.items).toHaveLength(100);
	expect(restored.state.items.every(item => item.title === `Changed ${item.number}`)).toBe(true);
});

it("does not install a seed invalidated while in flight, or extend a mismatched base", async () => {
	const f = fixture();
	const pending = Promise.withResolvers<Feed>();
	f.itemsV2.mockReturnValueOnce(pending.promise).mockResolvedValueOnce(seed([row(2)], "new.1"));
	const { ensureBots, useBotsStore } = await import("./bots");
	const published: string[] = [];
	useBotsStore.subscribe(state => {
		if (state.state.items.length) published.push(state.state.items[0].id);
	});
	ensureBots();
	f.change(null, true);
	pending.resolve(seed([row(1)], "old.9"));
	await settleFeed();
	expect(useBotsStore.getState().live).toBe(true);
	expect(published).not.toContain("row-1");
	f.itemsV2
		.mockResolvedValueOnce({
			protocol: 2,
			kind: "delta",
			base: "other.1",
			version: "other.2",
			set: [row(3)],
			remove: [],
			counts: {},
		})
		.mockResolvedValueOnce(seed([row(4)], "new.3"));
	f.change(null);
	await settleFeed();
	expect(useBotsStore.getState().state.items[0].id).toBe("row-4");
	expect(published).not.toContain("row-3");
	expect(f.itemsV2.mock.lastCall).toEqual([null, { protocol: 2, action: "itemsFeed" }]);
	f.itemsV2.mockResolvedValueOnce(seed([row(5)], "new.1"));
	await useBotsStore.getState().command({ action: "get" });
	expect(useBotsStore.getState().state.items[0].id).toBe("row-4");
});

it("negotiates each device, keeps its rows offline and never routes a colliding id to this computer", async () => {
	const f = fixture();
	let online = true;
	f.itemsV2.mockImplementation(async device =>
		device
			? seed([{ ...row(1), title: "On peer" }], "peer.1")
			: { ...seed([row(1)]), remote: [{ device: "peer", name: "Desk", online }] },
	);
	const { ensureBots, useBotsStore, listedItem } = await import("./bots");
	ensureBots();
	await settleFeed();
	expect(useBotsStore.getState().state.items).toHaveLength(2);
	const s = useBotsStore.getState();
	expect(listedItem(s.state, "peer", "row-1")?.title).toBe("On peer");
	expect(listedItem(s.state, undefined, "row-1")?.title).toBe("Summary 1");
	await s.command({ action: "item", id: "row-1", device: "peer", comment: "on peer" });
	expect(f.itemChange).toHaveBeenCalledWith("peer", { action: "item", id: "row-1", comment: "on peer" });
	online = false;
	f.change(null, true);
	await settleFeed();
	expect(useBotsStore.getState().state.remote?.[0].online).toBe(false);
	expect(listedItem(useBotsStore.getState().state, "peer", "row-1")?.title).toBe("On peer");
	await expect(s.command({ action: "item", id: "row-1", device: "peer", comment: "not here" })).rejects.toThrow();
	expect(f.itemChange).toHaveBeenCalledTimes(1);
	expect(f.legacy).not.toHaveBeenCalled();
});

describe("paired feed notification reads (#1093)", () => {
	const full = { protocol: 2, action: "itemsFeed" };
	const delta = { ...full, since: "peer.1" };
	const paired = async (peer: Feed = seed([], delta.since)) => {
		const f = fixture();
		const remote = { device: "peer", name: "Desk", online: true };
		f.itemsV2.mockImplementation(async device => (device ? peer : { ...seed([]), remote: [{ ...remote }] }));
		const { ensureBots, syncBotFeed, useBotsStore } = await import("./bots");
		ensureBots();
		await settleFeed();
		expect(f.itemsV2.mock.calls).toStrictEqual([
			[null, full],
			["peer", full],
		]);
		f.itemsV2.mockClear();
		return { ...f, remote, syncBotFeed, useBotsStore };
	};

	afterEach(() => vi.useRealTimers());

	it("echoes only the latest pending notice, outside the peer query, once", async () => {
		const f = await paired();
		const pending = Promise.withResolvers<Feed>();
		f.itemsV2.mockReturnValueOnce(pending.promise).mockResolvedValue(seed([row(3)], "peer.3"));
		f.change("peer", false, "first");
		f.change("peer", false, "second");
		f.change("peer", false, "third");
		expect(f.itemsV2).toHaveBeenCalledOnce();
		pending.resolve(seed([row(2)], "peer.2"));
		await settleFeed();
		expect(f.useBotsStore.getState().state.items.map(r => r.id)).toEqual(["row-3"]);
		f.syncBotFeed("peer");
		await settleFeed();
		f.change("peer");
		await settleFeed();
		const fresh = { ...full, since: "peer.3" };
		expect(f.itemsV2.mock.calls).toStrictEqual([
			["peer", delta, "first"],
			["peer", delta, "third"],
			["peer", fresh],
			["peer", fresh],
		]);
	});

	it.each(["before", "after"])("keeps a manual refresh queued %s a push independent", async order => {
		const f = await paired();
		const pending = Promise.withResolvers<Feed>();
		f.itemsV2.mockReturnValueOnce(pending.promise);
		f.change("peer", false, "first");
		if (order === "before") f.syncBotFeed("peer");
		f.change("peer", false, "second");
		if (order === "after") f.syncBotFeed("peer");
		pending.resolve(seed([], "peer.2"));
		await settleFeed();
		expect(f.itemsV2.mock.calls).toStrictEqual([
			["peer", delta, "first"],
			["peer", delta],
		]);
	});

	it("leaves recovery seeds, forced seeds and a new connection free of the previous notices", async () => {
		const f = await paired();
		f.itemsV2.mockResolvedValueOnce({
			protocol: 2,
			kind: "delta",
			base: "gap.1",
			version: "gap.2",
			set: [],
			remove: [],
			counts: {},
		});
		f.change("peer", false, "gap");
		await settleFeed();
		f.change("peer", true, "forced");
		await settleFeed();
		const pending = Promise.withResolvers<Feed>();
		f.itemsV2.mockReturnValueOnce(pending.promise);
		f.change("peer", false, "old");
		f.change("peer", false, "queued");
		for (const online of [false, true]) {
			f.remote.online = online;
			f.change(null, true);
			await settleFeed();
		}
		pending.resolve(seed([row(99)], "peer.99"));
		await settleFeed();
		expect(f.useBotsStore.getState().state.items).toEqual([]);
		expect(f.itemsV2.mock.calls.filter(([device]) => device === "peer")).toStrictEqual([
			["peer", delta, "gap"],
			["peer", full],
			["peer", full],
			["peer", delta, "old"],
			["peer", full],
		]);
	});

	it("retries a failed notification read without its notice", async () => {
		const f = await paired();
		vi.useFakeTimers();
		f.itemsV2.mockRejectedValueOnce(new Error("Disconnected"));
		f.change("peer", false, "retry");
		await vi.advanceTimersByTimeAsync(500);
		expect(f.itemsV2.mock.calls).toStrictEqual([
			["peer", delta, "retry"],
			["peer", delta],
		]);
	});

	it("never attaches a notice to a local or legacy cursor", async () => {
		const since = "v1:desk.2";
		const f = await paired({ ...seed([], since), legacy: true });
		f.change(null, false, "local");
		await settleFeed();
		f.change("peer", false, "legacy");
		await settleFeed();
		expect(f.itemsV2.mock.calls).toStrictEqual([
			[null, { ...full, since: "local.1" }],
			["peer", { ...full, since }],
		]);
	});
});

describe("versioned group read receipts (#1098)", () => {
	const group: Room = {
		id: "r1",
		name: "Crew",
		createdAt: at,
		members: [bot.id],
		roster: [{ id: bot.id, name: bot.name }],
		replyMode: "all",
		lastSeq: 200,
		ownerSeen: 0,
		seen: {},
		threads: {},
		messages: Array.from({ length: 200 }, (_, i) => ({
			id: `m${i + 1}`,
			seq: i + 1,
			at,
			author: bot.id,
			name: bot.name,
			text: `Reply ${i + 1}`,
			turns: [],
			hops: 0,
		})),
	};
	const posted = {
		...group,
		lastSeq: 201,
		messages: [...group.messages.slice(1), { ...group.messages[0], id: "m201", seq: 201 }],
	};
	const other = { ...group, id: "r2", messages: [], lastSeq: 0 };
	const request = { action: "roomSeen", id: group.id, seq: group.lastSeq } as const;
	const original = { ...seed([row(1)]), rooms: [group, other], roomSeenDelta: true } as const;
	const receipt = {
		protocol: 2,
		kind: "delta",
		base: "local.1",
		version: "local.2",
		roomSeen: [{ id: group.id, seq: group.lastSeq }],
		set: [],
		remove: [],
		counts: {},
	};

	it("keeps item subscriptions and the other 199 posts stable when a new post replaces the oldest", async () => {
		const f = fixture();
		const next = { ...original, version: "local.2", rooms: [posted, other] };
		f.itemsV2.mockResolvedValueOnce(structuredClone(original)).mockResolvedValueOnce(structuredClone(next));
		const { ensureBots, useBotsStore } = await import("./bots");
		ensureBots();
		await settleFeed();
		const before = useBotsStore.getState().state;
		const revisions = () => {
			const store = useBotsStore.getState();
			return [store.itemRevision(undefined, bot.id), store.linkRevision(undefined, bot.id)];
		};
		const first = revisions();
		f.change(null, true);
		await settleFeed();
		const after = useBotsStore.getState().state;
		expect(after.rooms![0].messages.at(-1)?.seq).toBe(201);
		expect(before.rooms![0].messages.slice(1).every((message, i) => message === after.rooms![0].messages[i])).toBe(
			true,
		);
		expect(after.rooms![1]).toBe(before.rooms![1]);
		expect(after.items).toBe(before.items);
		expect(after.bots).toBe(before.bots);
		expect(revisions()).toEqual(first);
		const changed = structuredClone(next);
		changed.version = "local.3";
		changed.counts[bot.id].archiveRevision++;
		f.itemsV2.mockResolvedValueOnce(changed);
		f.change(null, true);
		await settleFeed();
		expect(revisions()).not.toEqual(first);
	});

	it("keeps the strip and sidebar lists stable when a post also advances the archive revision (#1320)", async () => {
		const f = fixture();
		const remote = [{ device: "desk", name: "Desk", online: true }];
		const next = structuredClone({ ...original, version: "local.2", rooms: [posted, other], remote });
		next.counts[bot.id].archiveRevision++;
		f.itemsV2
			.mockResolvedValueOnce({ ...structuredClone(original), remote })
			.mockResolvedValueOnce(seed([], "desk.1"))
			.mockResolvedValueOnce(next);
		const { ensureBots, itemCounts, listedBotItems, useBotsStore } = await import("./bots");
		ensureBots();
		await settleFeed();
		const before = useBotsStore.getState().state;
		const rows = listedBotItems(before, undefined, bot.id);
		const revision = useBotsStore.getState().itemRevision(undefined, bot.id);
		const links = useBotsStore.getState().linkRevision(undefined, bot.id);
		f.change(null, true);
		await settleFeed();
		const after = useBotsStore.getState();
		expect(after.state.rooms?.[0].messages.at(-1)?.seq).toBe(201);
		expect(itemCounts(undefined, bot.id)?.archiveRevision).toBe(2);
		expect(after.itemRevision(undefined, bot.id)).toBeGreaterThan(revision);
		expect(after.linkRevision(undefined, bot.id)).toBeGreaterThan(links);
		expect(after.state.items).toBe(before.items);
		expect(after.state.bots).toBe(before.bots);
		expect(before.remote).toHaveLength(1);
		expect(after.state.remote).toBe(before.remote);
		expect(listedBotItems(after.state, undefined, bot.id)).toBe(rows);
	});

	it("publishes an edited item alongside a room post even when counts stay equal (#1267)", async () => {
		const f = fixture();
		const edited = { ...row(1), title: "New assignment", version: 2 };
		f.itemsV2
			.mockResolvedValueOnce(structuredClone(original))
			.mockResolvedValueOnce({ ...seed([edited], "local.2"), rooms: [posted, other] });
		const { ensureBots, useBotsStore, listedItemByNumber } = await import("./bots");
		ensureBots();
		await settleFeed();
		const before = useBotsStore.getState().itemRevision(undefined, bot.id);
		f.change(null, true);
		await settleFeed();
		const after = useBotsStore.getState();
		expect(after.itemRevision(undefined, bot.id)).toBeGreaterThan(before);
		expect(after.state.rooms?.[0].lastSeq).toBe(201);
		expect(after.state.items[0]).toEqual(edited);
		expect(listedItemByNumber(after.state, undefined, bot.id, 1)).toBe(after.state.items[0]);
	});

	it("reads a 200-post room with a single versioned change and reuses every post", async () => {
		const f = fixture();
		const seen = { ...group, ownerSeen: group.lastSeq };
		f.legacy.mockResolvedValue({ bots: [bot], items: [], rooms: [seen, other] });
		f.itemsV2
			.mockResolvedValueOnce(structuredClone(original))
			.mockImplementation(async (_, next) =>
				next.action === "itemsFeed" && next.since && next.roomSeenDelta
					? receipt
					: { ...seed([row(1)], "local.2"), rooms: structuredClone([seen, other]) },
			);
		const { ensureBots, useBotsStore } = await import("./bots");
		const { snapshots } = await import("../lib/snapshot-cache");
		ensureBots();
		await settleFeed();
		snapshots().flush();
		const before = useBotsStore.getState().state;
		f.itemsV2.mockClear();
		f.storage.setItem.mockClear();
		await useBotsStore.getState().command(request);
		const after = useBotsStore.getState().state;
		const first = before.rooms![0];
		const read = after.rooms![0];
		expect({
			forcedSeeds: f.itemsV2.mock.calls.filter(([, r]) => r.action === "itemsFeed" && !r.since).length,
			replacedPosts: read.messages.filter((post, i) => post !== first.messages[i]).length,
		}).toEqual({ forcedSeeds: 0, replacedPosts: 0 });
		expect(f.roomSeen).toHaveBeenCalledWith(request);
		expect(f.legacy).not.toHaveBeenCalled();
		expect(f.itemsV2.mock.calls).toEqual([
			[null, { protocol: 2, action: "itemsFeed", since: "local.1", roomSeenDelta: true }],
		]);
		expect(read.ownerSeen).toBe(group.lastSeq);
		expect(first.ownerSeen).toBe(0);
		expect(read.members).toBe(first.members);
		expect(read.roster).toBe(first.roster);
		expect(read.messages).toBe(first.messages);
		expect(after.rooms![1]).toBe(before.rooms![1]);
		expect(after.items).toBe(before.items);
		expect(after.bots).toBe(before.bots);
		expect(f.storage.setItem).not.toHaveBeenCalled();
		snapshots().flush();
		expect(f.storage.setItem.mock.calls.some(([, value]) => value.includes("Summary 1"))).toBe(false);
		vi.resetModules();
		expect((await import("./bots")).useBotsStore.getState().state.rooms?.[0].ownerSeen).toBe(group.lastSeq);
	});

	it("keeps the old peer request and reuses unchanged posts across its replacement seed", async () => {
		const f = fixture();
		const remote = [{ device: "desk", name: "Desk", online: true }];
		const next = structuredClone(group);
		next.ownerSeen = group.lastSeq;
		next.messages[3].turns = [{ bot: bot.id, name: bot.name, state: "passed", at }];
		f.itemsV2
			.mockResolvedValueOnce({ ...original, remote })
			.mockResolvedValueOnce({ ...seed([], "desk.1"), rooms: structuredClone([group, other]) })
			.mockResolvedValueOnce({ ...seed([], "desk.2"), rooms: structuredClone([next, other]) });
		f.legacy.mockResolvedValue({ bots: [], items: [] });
		const { ensureBots, useBotsStore } = await import("./bots");
		ensureBots();
		await settleFeed();
		const before = useBotsStore.getState().state;
		const read = { ...request, device: "desk" };
		await useBotsStore.getState().command(read);
		expect(f.roomSeen).not.toHaveBeenCalled();
		expect(f.legacy).toHaveBeenCalledWith(read);
		expect(f.itemsV2.mock.lastCall).toEqual(["desk", { protocol: 2, action: "itemsFeed", since: "desk.1" }]);
		const after = useBotsStore.getState().state;
		expect(after.rooms![0]).toBe(before.rooms![0]);
		expect(after.rooms![3]).toBe(before.rooms![3]);
		expect(after.bots[1]).toBe(before.bots[1]);
		const prior = before.rooms![2],
			updated = after.rooms![2];
		expect(updated.ownerSeen).toBe(group.lastSeq);
		expect(updated.roster).toBe(prior.roster);
		expect(updated.members).toBe(prior.members);
		expect(updated.messages.filter((post, i) => post !== prior.messages[i])).toEqual([next.messages[3]]);
	});

	it("does not reread a watermark already delivered by a push", async () => {
		const f = fixture();
		f.itemsV2.mockResolvedValueOnce(original).mockResolvedValueOnce(receipt);
		const { ensureBots, useBotsStore } = await import("./bots");
		ensureBots();
		await settleFeed();
		f.roomSeen.mockImplementationOnce(async () => {
			f.change(null);
			await settleFeed();
			return { roomSeen: { id: group.id, seq: group.lastSeq } };
		});
		await useBotsStore.getState().command(request);
		expect(f.itemsV2).toHaveBeenCalledTimes(2);
		expect(useBotsStore.getState().state.rooms![0].ownerSeen).toBe(group.lastSeq);
	});
});

it("restores a paired group's card-only reply and replaces it once when its host reconnects", async () => {
	const f = fixture();
	const uiMessages = [
		{
			version: "1.0",
			createSurface: {
				surfaceId: "shot",
				components: [{ id: "root", component: "Image", url: "C:/result.png" }],
			},
		},
	];
	const room: Room = {
		id: "r1",
		name: "Crew",
		members: [bot.id],
		roster: [{ id: bot.id, name: bot.name, device: "win" }],
		replyMode: "all",
		createdAt: at,
		messages: [{ id: "m1", seq: 1, at, author: bot.id, name: bot.name, text: "", turns: [], hops: 1, uiMessages }],
		lastSeq: 1,
		seen: {},
		threads: {},
	};
	const remote = [{ device: "desk", name: "Desk", online: true }];
	let version = "desk.1";
	f.itemsV2.mockImplementation(async device =>
		device ? { ...seed([], version), rooms: [structuredClone(room)] } : { ...seed([]), remote },
	);
	const { ensureBots } = await import("./bots");
	const { snapshots } = await import("../lib/snapshot-cache");
	ensureBots();
	await settleFeed();
	snapshots().flush();
	vi.resetModules();
	const restored = await import("./bots");
	const rooms = () => restored.useBotsStore.getState().state.rooms;
	expect(rooms()).toEqual([{ ...room, device: "desk" }]);
	version = "desk.2";
	uiMessages[0].createSurface.components[0].url = "C:/finished.png";
	room.messages[0] = { ...room.messages[0], text: "A\n\nB", uiOffsets: [1] };
	restored.ensureBots();
	await settleFeed();
	expect(rooms()).toEqual([{ ...room, device: "desk" }]);
	(await import("../lib/snapshot-cache")).snapshots().flush();
	vi.resetModules();
	const again = await import("./bots");
	expect(again.useBotsStore.getState().state.rooms).toEqual([{ ...room, device: "desk" }]);
});

it("lists every computer's groups and sends a change to the one that keeps the group", async () => {
	const f = fixture();
	const group = (device?: string) =>
		({
			id: "r1",
			name: "Crew",
			members: [],
			messages: [],
			lastSeq: 0,
			seen: {},
			threads: {},
			device,
		}) as unknown as Room;
	let online = true;
	f.itemsV2.mockImplementation(async device => {
		if (device === "peer") return { ...seed([], "peer.1"), rooms: [group()] };
		// An older Momo sends no groups.
		if (device) return seed([], "old.1");
		const remote = [
			{ device: "old", name: "Old", online: true },
			{ device: "peer", name: "Desk", online },
		];
		return { ...seed([]), rooms: [group()], remote };
	});
	const { ensureBots, useBotsStore } = await import("./bots");
	ensureBots();
	await settleFeed();
	const devices = () => useBotsStore.getState().state.rooms?.map(room => room.device);
	expect(devices()).toEqual([undefined, "peer"]);
	const { command } = useBotsStore.getState();
	const reads = () => f.itemsV2.mock.calls.map(([device]) => device);
	f.legacy.mockResolvedValue({ madeRoom: { id: "r2", device: "peer" } });
	f.itemsV2.mockClear();
	await command({ action: "roomDelete", id: "r1", device: "peer" });
	await command({ action: "roomDelete", id: "r1" });
	await command({ action: "roomCreate", name: "New", bots: ["b"] });
	expect(f.legacy.mock.calls).toEqual([
		[{ action: "roomDelete", id: "r1", device: "peer" }],
		[{ action: "roomDelete", id: "r1" }],
		[{ action: "roomCreate", name: "New", bots: ["b"] }],
	]);
	// The follow-up read is of the computer that changed: the reply names it for a new group.
	expect(reads().at(-1)).toBe("peer");
	online = false;
	f.change(null, true);
	await settleFeed();
	expect(devices()).toEqual([undefined, "peer"]);
	await expect(command({ action: "roomDelete", id: "r1", device: "peer" })).rejects.toThrow("bots.groups.away");
	expect(f.legacy).toHaveBeenCalledTimes(3);
});

it("pages a previous host, keeps the known page offline, and drops an in-flight page after archive replacement", async () => {
	const f = fixture();
	const closed = { ...row(3), status: "done", closedAt: at };
	const request = { protocol: 2, action: "itemsPage", id: "b" } as const;
	const page = { protocol: 2, legacy: true, closed: [closed], closedTotal: 1, next: null };
	const feed = {
		...seed([], "v1:desk.2"),
		legacy: true,
		counts: { b: { openCount: 0, closedTotal: 1, archiveRevision: 2 } },
	};
	f.itemsV2.mockResolvedValueOnce(feed);
	const { ensureBots, useBotsStore, itemCounts } = await import("./bots");
	const { queryItems, cachedItemQuery } = await import("./item-query");
	ensureBots();
	await settleFeed();
	expect(useBotsStore.getState().live).toBe(true);
	f.itemsV2.mockResolvedValueOnce(page);
	await expect(queryItems(null, request)).resolves.toEqual(page);
	f.itemsV2.mockRejectedValueOnce(new Error("Disconnected"));
	await expect(queryItems(null, request)).rejects.toThrow("Disconnected");
	expect(cachedItemQuery(null, request)).toEqual(page);
	expect(cachedItemQuery(null, { ...request, before: { at: 1, number: 3 } })).toBeUndefined();
	const delayed = Promise.withResolvers<unknown>();
	f.itemsV2.mockReturnValueOnce(delayed.promise);
	const old = queryItems(null, request);
	f.itemsV2.mockResolvedValueOnce({
		...feed,
		version: "v1:desk.3",
		counts: { b: { openCount: 1, closedTotal: 0, archiveRevision: 3 } },
	});
	f.change(null, true);
	await settleFeed();
	expect(itemCounts(undefined, "b")?.closedTotal).toBe(0);
	delayed.resolve(page);
	await expect(old).rejects.toThrow("changed during read");
	expect(cachedItemQuery(null, request)).toBeUndefined();
});

it("keeps the original create acknowledgement when the follow-up feed cannot be read", async () => {
	const f = fixture();
	const reply = { bots: [bot], items: [] };
	const command = vi.fn().mockResolvedValue(reply);
	vi.stubGlobal("window", { omp: { bots: { command, itemsV2: f.itemsV2 } } });
	f.itemsV2.mockRejectedValueOnce(new Error("Lost connection after create"));
	const { useBotsStore } = await import("./bots");
	await expect(useBotsStore.getState().command({ action: "create", name: bot.name })).resolves.toEqual(reply);
	expect(command).toHaveBeenCalledTimes(1);
});

it.each([
	["live", { live: true }],
	["activeWorkers", { activeWorkers: 0 }],
] as const)("publishes a new state reference when only %s changes in a delta", async (field, observation) => {
	const f = fixture();
	const working = { ...row(1), status: "working" as const };
	f.itemsV2
		.mockResolvedValueOnce(seed([working], "desk.1"))
		.mockResolvedValueOnce({
			protocol: 2,
			kind: "delta",
			base: "desk.1",
			version: "desk.2",
			set: [{ ...working, ...observation }],
			remove: [],
			counts: {},
		})
		.mockResolvedValueOnce({
			protocol: 2,
			kind: "delta",
			base: "desk.2",
			version: "desk.3",
			set: [working],
			remove: [],
			counts: {},
		});
	const { ensureBots, useBotsStore } = await import("./bots");
	ensureBots();
	await settleFeed();
	expect(useBotsStore.getState().live).toBe(true);
	const initial = useBotsStore.getState().state;
	f.change(null);
	await settleFeed();
	expect(useBotsStore.getState().state).not.toBe(initial);
	const liveState = useBotsStore.getState().state;
	expect(liveState.items[0]).toMatchObject({ id: "row-1", ...observation });
	f.change(null);
	await settleFeed();
	expect(useBotsStore.getState().state).not.toBe(liveState);
	expect(useBotsStore.getState().state.items[0]).not.toHaveProperty(field);
});

describe("this computer's feed read refused at launch (#139)", () => {
	const peerBot: Bot = { ...bot, id: "p", name: "Desk bot", folder: "/desk" };
	const peerSeed = (): Feed => ({ ...seed([], "peer.1"), bots: [peerBot], counts: {} });
	const refused = () => Object.assign(new Error("Routines, bots, trackers and projects service is not connected"));

	afterEach(() => vi.useRealTimers());

	it("reads the local feed again until it answers, and lists its bot before the paired host's", async () => {
		vi.useFakeTimers();
		const f = fixture();
		let up = false;
		f.itemsV2.mockImplementation(async device => {
			if (device) return peerSeed();
			if (!up) throw refused();
			return { ...seed([]), remote: [{ device: "peer", name: "Desk", online: true }] };
		});
		const { useRemoteStore } = await import("./remote");
		useRemoteStore.setState({
			state: { hosts: [{ deviceId: "peer", name: "Desk", state: "online" }] },
		} as never);
		const { ensureBots, useBotsStore } = await import("./bots");
		ensureBots();
		await vi.advanceTimersByTimeAsync(0);
		// The paired host's link answers; this computer's own read was refused.
		expect(useBotsStore.getState().state.bots.map(b => b.id)).toEqual(["p"]);
		expect(useBotsStore.getState().live).toBe(false);
		await vi.advanceTimersByTimeAsync(500);
		expect(useBotsStore.getState().state.bots.map(b => b.id)).toEqual(["p"]);
		up = true;
		await vi.advanceTimersByTimeAsync(1000);
		expect(useBotsStore.getState().live).toBe(true);
		expect(useBotsStore.getState().state.bots.map(b => [b.id, b.device])).toEqual([
			["b", undefined],
			["p", "peer"],
		]);
		// Answered: no read is left scheduled.
		const reads = f.itemsV2.mock.calls.filter(([device]) => device === null).length;
		await vi.advanceTimersByTimeAsync(60_000);
		expect(f.itemsV2.mock.calls.filter(([device]) => device === null)).toHaveLength(reads);
	});

	it("keeps the listed bots through a failed read and backs off to a capped delay", async () => {
		vi.useFakeTimers();
		const f = fixture();
		f.itemsV2.mockResolvedValueOnce(seed([row(1)]));
		const { ensureBots, useBotsStore } = await import("./bots");
		ensureBots();
		await vi.advanceTimersByTimeAsync(0);
		expect(useBotsStore.getState().state.bots.map(b => b.id)).toEqual(["b"]);
		f.itemsV2.mockRejectedValue(refused());
		f.change(null, true);
		await vi.advanceTimersByTimeAsync(0);
		expect(useBotsStore.getState().state.bots.map(b => b.id)).toEqual(["b"]);
		const count = () => f.itemsV2.mock.calls.length;
		const before = count();
		// 0.5 s, 1 s, 2 s, … then every 30 s.
		await vi.advanceTimersByTimeAsync(500 + 1000 + 2000 + 4000 + 8000 + 16000);
		expect(count() - before).toBe(6);
		await vi.advanceTimersByTimeAsync(29_999);
		expect(count() - before).toBe(6);
		await vi.advanceTimersByTimeAsync(1);
		expect(count() - before).toBe(7);
		expect(useBotsStore.getState().state.bots.map(b => b.id)).toEqual(["b"]);
		f.itemsV2.mockResolvedValue(seed([row(1)], "local.2"));
		await vi.advanceTimersByTimeAsync(30_000);
		expect(useBotsStore.getState().state.items[0].id).toBe("row-1");
		const settled = count();
		await vi.advanceTimersByTimeAsync(120_000);
		expect(count()).toBe(settled);
	});

	it("reads a refused feed again when the window comes back, without waiting out the retry", async () => {
		vi.useFakeTimers();
		const f = fixture();
		const target = new EventTarget();
		const omp = (window as unknown as { omp: unknown }).omp;
		vi.stubGlobal("window", Object.assign(target, { omp }));
		vi.stubGlobal("document", Object.assign(new EventTarget(), { visibilityState: "visible" }));
		f.itemsV2.mockRejectedValueOnce(refused()).mockResolvedValueOnce(seed([]));
		const { ensureBots, useBotsStore } = await import("./bots");
		ensureBots();
		await vi.advanceTimersByTimeAsync(0);
		expect(useBotsStore.getState().live).toBe(false);
		target.dispatchEvent(new Event("focus"));
		await vi.advanceTimersByTimeAsync(0);
		expect(useBotsStore.getState().live).toBe(true);
		expect(useBotsStore.getState().state.bots.map(b => b.id)).toEqual(["b"]);
	});
});

it("keeps this computer's bots in the launch cache through many row updates (#139)", async () => {
	const f = fixture();
	const { KIND_LIMITS } = await import("../lib/snapshot-cache");
	const rows = KIND_LIMITS.panel + 10;
	f.itemsV2.mockResolvedValueOnce(seed(Array.from({ length: rows }, (_, i) => row(i + 1))));
	const { ensureBots, useBotsStore } = await import("./bots");
	ensureBots();
	await settleFeed();
	expect(useBotsStore.getState().live).toBe(true);
	// More row patches than the panel cache keeps (one per changed row): without care the head goes first.
	for (let version = 2; version <= rows + 1; version++) {
		f.itemsV2.mockResolvedValueOnce({
			protocol: 2,
			kind: "delta",
			base: `local.${version - 1}`,
			version: `local.${version}`,
			set: [{ ...row(version - 1), lastEvent: version, version }],
			remove: [],
			counts: {},
		});
		// Wait for this push to publish before delivering the next one. Polling
		// for each row adds an entire waitFor interval to every update.
		await new Promise<void>(resolve => {
			const unsubscribe = useBotsStore.subscribe(() => {
				unsubscribe();
				resolve();
			});
			f.change(null);
		});
		expect(useBotsStore.getState().state.items.some(item => item.version === version)).toBe(true);
	}
	(await import("../lib/snapshot-cache")).snapshots().flush();
	vi.resetModules();
	const restored = (await import("./bots")).useBotsStore.getState();
	expect(restored.live).toBe(false);
	expect(restored.state.bots.map(b => b.id)).toEqual(["b"]);
	// And its items, each at its last version: the patches never pushed out the pages they patch.
	expect(restored.state.items).toHaveLength(rows);
	expect(restored.state.items.every(item => item.version === item.number + 1)).toBe(true);
});

// #183: a paired device made `화물인` on this computer (`host.bots.command` create), or the CLI did (`momo bot create`).
// Only the window that runs a command reads its result itself; every other window, the host's own included, learns of
// the bot from the core's `itemsV2Changed` push alone, and must not keep it out of its list when that push is lost.
describe("a bot made on this computer by a paired device or the CLI (#183)", () => {
	const made: Bot = { ...bot, id: "bot-4a9da55f5472", name: "화물인", folder: "/bots/화물인" };
	const withMade = (version: string): Feed => ({
		...seed([], version),
		bots: [bot, made],
		counts: { b: { openCount: 0, closedTotal: 0, archiveRevision: 1 } },
	});

	it("lists the bot from the core's push alone, with no command from this window", async () => {
		const f = fixture();
		f.itemsV2.mockResolvedValueOnce(seed([])).mockResolvedValueOnce(withMade("local.3"));
		const { ensureBots, useBotsStore } = await import("./bots");
		ensureBots();
		await settleFeed();
		expect(useBotsStore.getState().live).toBe(true);
		expect(useBotsStore.getState().state.bots.map(b => b.name)).toEqual(["Courier"]);
		f.change(null);
		await settleFeed();
		expect(useBotsStore.getState().state.bots.map(b => b.name)).toEqual(["Courier", "화물인"]);
		// A feed read from the version the window holds; no legacy read or command.
		expect(f.itemsV2.mock.calls[1]).toEqual([null, { protocol: 2, action: "itemsFeed", since: "local.1" }]);
		expect(f.legacy).not.toHaveBeenCalled();
	});

	it("reads this computer's feed again when the window comes back, so a lost push does not hide the bot", async () => {
		const f = fixture();
		const target = new EventTarget();
		const omp = (window as unknown as { omp: unknown }).omp;
		vi.stubGlobal("window", Object.assign(target, { omp }));
		vi.stubGlobal("document", Object.assign(new EventTarget(), { visibilityState: "visible" }));
		f.itemsV2.mockResolvedValueOnce(seed([])).mockResolvedValueOnce(withMade("local.3"));
		const { ensureBots, useBotsStore } = await import("./bots");
		ensureBots();
		await settleFeed();
		expect(useBotsStore.getState().live).toBe(true);
		// The push never arrived; the feed is ready, so before #183 coming back read nothing.
		target.dispatchEvent(new Event("focus"));
		await settleFeed();
		expect(useBotsStore.getState().state.bots.map(b => b.name)).toEqual(["Courier", "화물인"]);
	});

	it("reads every feed again after the shell's push stream reset (resync)", async () => {
		const f = fixture();
		f.itemsV2.mockImplementation(async device =>
			device ? { ...seed([], "peer.1"), bots: [], counts: {} } : seed([]),
		);
		const { useRemoteStore } = await import("./remote");
		useRemoteStore.setState({
			state: { hosts: [{ deviceId: "peer", name: "Desk", state: "online" }] },
		} as never);
		const { ensureBots, reloadBotFeeds, useBotsStore } = await import("./bots");
		ensureBots();
		await settleFeed();
		expect(useBotsStore.getState().live).toBe(true);
		expect(f.itemsV2.mock.calls.some(([device]) => device === "peer")).toBe(true);
		f.itemsV2.mockImplementation(async device =>
			device ? { ...seed([], "peer.1"), bots: [], counts: {} } : withMade("local.3"),
		);
		const before = f.itemsV2.mock.calls.length;
		reloadBotFeeds();
		await settleFeed();
		expect(useBotsStore.getState().state.bots.map(b => b.name)).toEqual(["Courier", "화물인"]);
		expect(new Set(f.itemsV2.mock.calls.slice(before).map(([device]) => device))).toEqual(new Set([null, "peer"]));
	});

	it("reads nothing before the feeds are subscribed", async () => {
		const f = fixture();
		const { reloadBotFeeds } = await import("./bots");
		reloadBotFeeds();
		expect(f.itemsV2).not.toHaveBeenCalled();
	});
});

describe("stale completed items never stick open across reconnects, missed pushes or drift (#233)", () => {
	afterEach(() => vi.useRealTimers());

	it("re-reads an online paired host on window focus even after its feed was ready, clearing completed items", async () => {
		const f = fixture();
		const target = new EventTarget();
		const omp = (window as unknown as { omp: unknown }).omp;
		vi.stubGlobal("window", Object.assign(target, { omp }));
		vi.stubGlobal("document", Object.assign(new EventTarget(), { visibilityState: "visible" }));
		const staleWorking = { ...row(198), status: "working" as const };
		const stalePlanned = { ...row(203), status: "planned" as const };
		const freshWorking = { ...row(232), status: "working" as const };
		let hostClosedStale = false;
		f.itemsV2.mockImplementation(async (device, request) => {
			if (!device) return { ...seed([]), remote: [{ device: "macmini", name: "Mac mini", online: true }] };
			if (!hostClosedStale) return seed([staleWorking, stalePlanned], "mini.1");
			if (request.action === "itemsFeed" && request.since === "mini.1") {
				return {
					protocol: 2,
					kind: "delta",
					base: "mini.1",
					version: "mini.5",
					set: [freshWorking],
					remove: [staleWorking.id, stalePlanned.id],
					counts: { b: { openCount: 1, closedTotal: 2, archiveRevision: 5 } },
				};
			}
			return seed([freshWorking], "mini.5");
		});
		const { useRemoteStore } = await import("./remote");
		useRemoteStore.setState({
			state: { hosts: [{ deviceId: "macmini", name: "Mac mini", state: "online" }] },
		} as never);
		const { ensureBots, listedBotItems, useBotsStore } = await import("./bots");
		ensureBots();
		await settleFeed();
		expect(listedBotItems(useBotsStore.getState().state, "macmini", "b").map(r => r.number)).toEqual([198, 203]);
		expect(useBotsStore.getState().hostLive("macmini")).toBe(true);

		// Items 198 & 203 complete on Mac mini while pushes are dropped; returning to the window catches up.
		hostClosedStale = true;
		target.dispatchEvent(new Event("focus"));
		await settleFeed();
		expect(listedBotItems(useBotsStore.getState().state, "macmini", "b").map(r => r.number)).toEqual([232]);
	});

	it("forces a full seed on mobile web reconnect and resync, clearing pre-restart working/planned rows", async () => {
		const f = fixture();
		const stale = [
			{ ...row(198), status: "working" as const },
			{ ...row(199), status: "working" as const },
			{ ...row(203), status: "planned" as const },
		];
		const fresh = [{ ...row(232), status: "working" as const }];
		let onConn: ((state: "open" | "reconnecting") => void) | undefined;
		const { setWebRuntime } = await import("../web/runtime");
		setWebRuntime({
			onConnectionState: (listener: (state: "open" | "reconnecting") => void) => {
				onConn = listener;
				return () => {};
			},
		} as never);
		try {
			f.itemsV2
				.mockResolvedValueOnce(seed(stale, "run-old.50"))
				.mockResolvedValueOnce(seed(fresh, "run-new.1"))
				.mockResolvedValueOnce(seed([], "run-new.2"));
			const { ensureBots, listedBotItems, reloadBotFeeds, useBotsStore } = await import("./bots");
			ensureBots();
			await settleFeed();
			expect(listedBotItems(useBotsStore.getState().state, undefined, "b").map(r => r.number)).toEqual([
				198, 199, 203,
			]);

			onConn?.("open");
			await settleFeed();
			expect(listedBotItems(useBotsStore.getState().state, undefined, "b").map(r => r.number)).toEqual([232]);
			expect(f.itemsV2.mock.calls[1]).toEqual([null, { protocol: 2, action: "itemsFeed" }]);

			reloadBotFeeds();
			await settleFeed();
			expect(listedBotItems(useBotsStore.getState().state, undefined, "b")).toHaveLength(0);
			expect(f.itemsV2.mock.calls[2]).toEqual([null, { protocol: 2, action: "itemsFeed" }]);
		} finally {
			setWebRuntime(null as never);
		}
	});

	it("detects openCount drift in a delta and immediately fetches a clean full seed", async () => {
		const f = fixture();
		const staleWorking = { ...row(198), status: "working" as const };
		const stalePlanned = { ...row(203), status: "planned" as const };
		const freshWorking = { ...row(232), status: "working" as const };
		f.itemsV2
			.mockResolvedValueOnce(seed([staleWorking, stalePlanned], "desk.1"))
			// Simulated drifted delta: adds #232 and reports openCount: 1, but missed removing #198/#203.
			.mockResolvedValueOnce({
				protocol: 2,
				kind: "delta",
				base: "desk.1",
				version: "desk.2",
				set: [freshWorking],
				remove: [],
				counts: { b: { openCount: 1, closedTotal: 2, archiveRevision: 2 } },
			})
			// Automatic recovery full seed returns only the authoritative open row #232.
			.mockResolvedValueOnce({
				...seed([freshWorking], "desk.2"),
				counts: { b: { openCount: 1, closedTotal: 2, archiveRevision: 2 } },
			});
		const { ensureBots, listedBotItems, useBotsStore } = await import("./bots");
		const published: number[][] = [];
		useBotsStore.subscribe(s => {
			published.push(listedBotItems(s.state, undefined, "b").map(r => r.number));
		});
		ensureBots();
		await settleFeed();
		expect(listedBotItems(useBotsStore.getState().state, undefined, "b").map(r => r.number)).toEqual([198, 203]);

		f.change(null);
		await settleFeed();
		expect(listedBotItems(useBotsStore.getState().state, undefined, "b").map(r => r.number)).toEqual([232]);
		expect(f.itemsV2.mock.lastCall).toEqual([null, { protocol: 2, action: "itemsFeed" }]);
		// Never published the drifted intermediate combination [198, 203, 232].
		expect(published).not.toContainEqual([198, 203, 232]);
	});

	it("keeps a forced seed as a seed when interrupted mid-flight or retried after failure", async () => {
		vi.useFakeTimers();
		const f = fixture();
		const inFlight = Promise.withResolvers<Feed>();
		f.itemsV2
			.mockResolvedValueOnce(seed([row(198)], "desk.1"))
			.mockReturnValueOnce(inFlight.promise)
			.mockRejectedValueOnce(new Error("transient"))
			.mockResolvedValueOnce(seed([row(232)], "desk.3"));
		const { ensureBots, listedBotItems, useBotsStore } = await import("./bots");
		ensureBots();
		await vi.advanceTimersByTimeAsync(0);
		expect(listedBotItems(useBotsStore.getState().state, undefined, "b").map(r => r.number)).toEqual([198]);

		// Start a forced reseed, then interrupt it with a non-reseed push while in flight.
		f.change(null, true);
		f.change(null, false);
		inFlight.resolve(seed([row(200)], "desk.2"));
		await vi.advanceTimersByTimeAsync(0);
		// Retry after failure must also keep `since` omitted (full seed).
		await vi.advanceTimersByTimeAsync(500);
		expect(listedBotItems(useBotsStore.getState().state, undefined, "b").map(r => r.number)).toEqual([232]);
		expect(f.itemsV2.mock.calls.slice(1)).toEqual([
			[null, { protocol: 2, action: "itemsFeed" }],
			[null, { protocol: 2, action: "itemsFeed" }],
			[null, { protocol: 2, action: "itemsFeed" }],
		]);
	});

	it("forces a full seed when a paired host returns online and never marks an offline mirror as hostLive", async () => {
		const f = fixture();
		let online = false;
		const stale = { ...row(198), status: "working" as const };
		const fresh = { ...row(232), status: "working" as const };
		f.itemsV2.mockImplementation(async device => {
			if (!device) return { ...seed([]), remote: [{ device: "macmini", name: "Mac mini", online }] };
			return online ? seed([fresh], "mini-new.1") : seed([stale], "mini-old.1");
		});
		const { useRemoteStore } = await import("./remote");
		useRemoteStore.setState({
			state: { hosts: [{ deviceId: "macmini", name: "Mac mini", state: "offline" }] },
		} as never);
		const { ensureBots, listedBotItems, useBotsStore } = await import("./bots");
		ensureBots();
		await settleFeed();
		expect(listedBotItems(useBotsStore.getState().state, "macmini", "b").map(r => r.number)).toEqual([198]);
		expect(useBotsStore.getState().hostLive("macmini")).toBe(false);

		online = true;
		useRemoteStore.setState({
			state: { hosts: [{ deviceId: "macmini", name: "Mac mini", state: "online" }] },
		} as never);
		await settleFeed();
		expect(listedBotItems(useBotsStore.getState().state, "macmini", "b").map(r => r.number)).toEqual([232]);
		expect(useBotsStore.getState().hostLive("macmini")).toBe(true);
		const peerCalls = f.itemsV2.mock.calls.filter(([device]) => device === "macmini");
		expect(peerCalls.at(-1)).toEqual(["macmini", { protocol: 2, action: "itemsFeed" }]);
	});
});

it("follows a moved bot's confirmed closed chats only on their own device", async () => {
	const f = fixture();
	const old = "/sessions/old/chat.jsonl";
	const moved = "/sessions/new/chat.jsonl";
	const native = "thread_current";
	const folder = "/bots/Courier";
	const local = { ...bot, folder: "/bots/모모-2", home: old, sessions: [old, native] };
	f.itemsV2.mockResolvedValueOnce({ ...seed([]), bots: [local] });
	const { ensureBots } = await import("./bots");
	const { useTabsStore } = await import("./tabs");
	ensureBots();
	await settleFeed();
	const chat = { kind: "chat" as const, cwd: local.folder.normalize("NFD"), sessionPath: old };
	const peer = { ...chat, device: "peer" };
	const project = { ...chat, sessionPath: "/sessions/unrelated" };
	const handle = { cwd: local.folder, nativeId: native, accountId: "a" };
	const other = { ...chat, sessionPath: native, resumeHandle: handle };
	useTabsStore.setState({ closedTabs: [chat, peer, project, other] });
	f.itemsV2.mockResolvedValueOnce({
		...seed([], "local.2"),
		bots: [{ ...local, folder, home: moved, sessions: [moved, native], sessionAliases: { [old]: moved } }],
	});
	f.change(null, true);
	await settleFeed();
	expect(useTabsStore.getState().closedTabs).toEqual([
		{ ...chat, cwd: folder, sessionPath: moved },
		peer,
		project,
		{ ...other, cwd: folder, resumeHandle: { ...handle, cwd: folder } },
	]);
});

it.each([undefined, "desk"])(
	"refreshes every member's own feed after a group pick on %s without waiting for pushes",
	async device => {
		const f = fixture();
		const model = { backend: { kind: "omp" } as const, modelId: "anthropic/opus", effort: "high" };
		const room: Room = {
			id: "crew",
			name: "Crew",
			createdAt: at,
			members: ["b", "rex"],
			replyMode: "all",
			roster: [
				{ id: "b", name: bot.name },
				{ id: "rex", name: "Rex", device: "desk" },
			],
			lastSeq: 0,
			seen: {},
			threads: {},
			messages: [],
		};
		let picked = false;
		f.legacy.mockImplementation(async () => {
			picked = true;
			return {};
		});
		f.itemsV2.mockImplementation(async host => ({
			...seed([], `${host ?? "local"}.${picked ? 2 : 1}`),
			rooms: (host ?? undefined) === device ? [room] : [],
			bots: [{ ...bot, id: host === "desk" ? "rex" : (host ?? "b"), ...(picked && { runs: model }) }],
			remote: host ? [] : ["desk", "other"].map(device => ({ device, name: device, online: true })),
		}));
		const { ensureBots, useBotsStore } = await import("./bots");
		ensureBots();
		await settleFeed();
		f.itemsV2.mockClear();
		await useBotsStore.getState().command({ action: "roomModel", id: room.id, device, model });
		expect(useBotsStore.getState().state.bots.map(b => b.runs)).toEqual([model, model, undefined]);
		expect(f.itemsV2.mock.calls.map(([host]) => host)).not.toContain("other");
	},
);
