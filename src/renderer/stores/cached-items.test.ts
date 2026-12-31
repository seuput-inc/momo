import { describe, expect, it } from "vitest";
import { type ItemsV2Request, parseItemsV2Reply } from "../../shared/items-v2";
import { cachedItemsReply } from "./cached-items";

const at = "2026-01-02T00:00:00Z";
const images = [{ name: "sample.png", url: `momo-image:${"a".repeat(64)}` }];
const question = {
	text: "Which?",
	options: ["a", "b"],
	id: 4,
	recommended: 1,
	images,
	decisions: [{ question: "One", options: ["a"], recommended: 0, multi: true, images }],
};
const row = {
	usageTotal: 42,
	startup: "queued",
	reviewPassed: true,
	stage: "merge",
	landing: "unpublished",
	activeWorkers: 0,
	workerPresence: "idle",
	id: "i1",
	bot: "one",
	number: 1,
	session: "chat",
	title: "Item 1",
	version: 3,
	createdAt: at,
	updatedAt: at,
	question,
	wait: { text: "a deploy", until: at, at },
	closedAt: at,
	closed: 1,
	snoozedUntil: at,
	after: "i0",
	afterNumber: 7,
	stale: true,
	limitUntil: at,
	project: "momo",
	projectFolder: "/w",
	projectDevice: "mini",
};
const summary = {
	...row,
	touched: 1,
	askedAt: 5,
	sessionLinks: ["s1"],
	live: true,
	workerDone: true,
	lastEvent: 9,
	othersLast: 8,
};
const worker = {
	session: "s1",
	device: "mini",
	origin: "opened",
	openedBySession: "chat",
	title: "Worker",
	cwd: "/w",
	branch: "main",
	worktree: "/w/tree",
	since: at,
	state: "working",
	tabId: "t1",
	throwaway: false,
	itemId: "i1",
	itemNumber: 1,
	itemTitle: "Item 1",
	holdsItem: true,
	reviewer: true,
	startup: "starting",
	live: {
		usageTotal: 1,
		tokensPerSecond: 2.5,
		estimatedRate: true,
		tool: "bash",
		detail: "ls",
		phase: "run",
		model: "p/m",
		speed: "fast",
		progress: "1/2",
		elapsed: 10,
	},
};
const bot = {
	id: "one",
	name: "One",
	folder: "bot",
	home: "/h",
	chatHome: "/c",
	legacyPeerRequest: "r",
	sessions: ["chat"],
	sessionAliases: { old: "chat" },
	sessionTitles: { chat: "Plan" },
	paused: false,
	model: "p/m",
	runs: { backend: { kind: "direct_api", provider: "open_ai" }, modelId: "m", subProvider: "p", effort: "high" },
	autoApprove: false,
	reach: ["/w"],
	staleDays: 7,
	createdAt: at,
	itemReceipts: true,
	chatApproval: "write",
	allPaired: true,
	workers: [worker],
	workerLinks: [{ session: "s1", openedBySession: "chat", tabId: "t1" }],
	skillProjects: ["/w"],
	hostMcp: ["mail"],
	launch: ["x"],
	specialty: "code",
	itemsSeen: 3,
	firstRun: false,
	peerPending: "home",
	kickoffs: ["k"],
	kickoffSilent: true,
};
const room = {
	id: "r1",
	device: "mini",
	name: "Room",
	members: ["one"],
	roster: [{ id: "one", name: "One", device: "mini" }],
	ownerSeen: 1,
	replyMode: "bot:one",
	createdAt: at,
	lastSeq: 1,
	seen: { one: 1 },
	threads: { one: "chat" },
	messages: [
		{
			id: "m1",
			seq: 1,
			at,
			author: "one",
			name: "One",
			text: "hi",
			turns: [{ bot: "one", name: "One", state: "failed", at, error: "x", delivered: true }],
			hops: 0,
			root: 1,
			attachments: [{ name: "a", path: "/a", mimeType: "text/plain", size: 1 }],
			uiMessages: [{ version: "1.0", deleteSurface: { surfaceId: "summary" } }],
			uiOffsets: [1],
			uiInRoom: true,
			relay: { direction: "incoming", peer: "Guest" },
		},
	],
};
const event = {
	id: 4,
	at,
	actor: "bot",
	kind: "asked",
	text: "t",
	from: "planned",
	note: "n",
	field: "title",
	before: "a",
	after: "b",
	request: "q",
	report: "r",
	question: 4,
	early: true,
	link: "s1",
	state: "done",
};
const evidence = {
	report: "m1",
	source: "check",
	command: "lint",
	status: "passed",
	generation: 1,
	passed: true,
	fingerprint: "f",
	doneMeans: "passes",
	run: "r1",
};
const meta = { protocol: 2, legacy: true };
const SAMPLES: [ItemsV2Request, Record<string, unknown>][] = [
	[
		{ protocol: 2, action: "itemsFeed" },
		{
			...meta,
			kind: "seed",
			version: "v.1",
			open: [{ ...summary, status: "needs_you" }],
			counts: { one: { openCount: 1, closedTotal: 2, archiveRevision: 3 } },
			bots: [bot],
			remote: [{ device: "mini", name: "Mini", online: true }],
			rooms: [room],
		},
	],
	[
		{ protocol: 2, action: "itemsLinked", bot: "one", sessions: ["s1"] },
		{ ...meta, links: [{ session: "s1", number: 1, title: "Item 1", doneId: "i1" }] },
	],
	[
		{ protocol: 2, action: "itemsPage", id: "one" },
		{
			...meta,
			closed: [{ ...summary, status: "done" }],
			closedTotal: 2,
			doneTotal: 1,
			next: { at: 1, number: 1 },
			unreadTotal: 0,
		},
	],
	[
		{ protocol: 2, action: "itemDetail", bot: "one", id: "i1" },
		{
			...meta,
			item: {
				...row,
				status: "done",
				touched: 1,
				description: "d",
				doneMeans: "m",
				evidence: [evidence],
				closeNote: "c",
				links: [{ kind: "session", ref: "s1", title: "t", state: "done" }],
			},
			events: [event],
			asks: [event],
			beforeEvent: 1,
			afterEvent: 9,
		},
	],
];

type Path = (string | number)[];
/** Every place in `value`, the containers included. */
function places(value: unknown, path: Path = []): Path[] {
	if (typeof value !== "object" || value === null) return [path];
	return [
		...(path.length ? [path] : []),
		...Object.entries(value).flatMap(([field, entry]) =>
			places(entry, [...path, Array.isArray(value) ? Number(field) : field]),
		),
	];
}
const GONE = Symbol("gone");
function damaged(sample: unknown, path: Path, next: unknown): unknown {
	const copy = structuredClone(sample);
	// biome-ignore lint/suspicious/noExplicitAny: a walk to any place of an untyped sample.
	let at = copy as any;
	for (const step of path.slice(0, -1)) at = at[step];
	const last = path.at(-1) as string | number;
	if (next !== GONE) at[last] = next;
	else if (Array.isArray(at)) at.splice(Number(last), 1);
	else delete at[last];
	return copy;
}
function schemaReads(request: ItemsV2Request, raw: unknown): unknown {
	try {
		return parseItemsV2Reply(request, raw);
	} catch {
		return undefined;
	}
}

describe("a stored bot feed or item page", () => {
	it.each(SAMPLES)("reads what the schema reads, whole or damaged in any one place: $action", (request, sample) => {
		expect(cachedItemsReply(request, sample)).toEqual(sample);
		expect(schemaReads(request, sample)).toEqual(sample);
		for (const path of places(sample))
			for (const next of [GONE, null, 7, -1, 1.5, "x", "", " x", true, false, [], {}, [7], { x: 7 }]) {
				const raw = damaged(sample, path, next);
				// Unknown fields are kept here and dropped by the schema; everything else is the schema's own answer.
				const read = cachedItemsReply(request, raw);
				const expected = schemaReads(request, raw);
				const where = `${path.join(".")} = ${String(next === GONE ? "gone" : JSON.stringify(next))}`;
				if (!read || !expected) expect(read, where).toEqual(expected);
				else expect(read, where).toMatchObject(JSON.parse(JSON.stringify(expected)));
			}
	});

	it("never takes a reply that is not cached, or one to another request", () => {
		const [, linked] = SAMPLES[1];
		expect(cachedItemsReply({ protocol: 2, action: "itemsLive", bot: "one" }, { protocol: 2, live: [] })).toBe(
			undefined,
		);
		expect(cachedItemsReply({ protocol: 2, action: "itemsLinked", bot: "one", sessions: ["s2"] }, linked)).toBe(
			undefined,
		);
	});
});
