import { describe, expect, it } from "vitest";
import { z } from "zod/mini";
import {
	ItemChangeRequestSchema,
	ItemChangeResultSchema,
	ItemsV2RequestSchema,
	parseItemsV2Reply,
	projectLegacyItemsV2,
} from "./items-v2";

const at = "2026-01-02T00:00:00Z";
const bot = {
	id: "one",
	name: "One",
	folder: "bot",
	home: null,
	sessions: [],
	paused: false,
	model: null,
	autoApprove: false,
	reach: [],
	staleDays: 7,
	createdAt: at,
};
const old = (items: unknown[]) => ({ version: "old.8", state: { bots: [bot], items } });
const item = (n: number) => ({
	id: `i${n}`,
	bot: bot.id,
	number: n,
	session: "chat",
	title: `Item ${n}`,
	status: "done",
	version: 3,
	createdAt: at,
	updatedAt: at,
	links: [],
	events: [],
});
const feed = { protocol: 2, action: "itemsFeed" } as const;
const page = { protocol: 2, action: "itemsPage", id: bot.id } as const;
const detail = { protocol: 2, action: "itemDetail", id: "i1", bot: bot.id } as const;
const receipt = { protocol: 2, action: "itemReceipt", id: "i1", bot: bot.id, requestId: "retry" } as const;

describe("protocol 2 across host versions", () => {
	it("keeps staged and unstaged items in one list for both generations of readers", () => {
		const rows = [
			{ ...item(1), status: "working" },
			{ ...item(2), status: "working", stage: "review" },
			{ ...item(3), status: "working", stage: "merge" },
		];
		const seed = parseItemsV2Reply(feed, projectLegacyItemsV2(feed, old(rows)));
		if (seed.kind !== "seed") throw new Error("Expected seed");
		expect(seed.open.map(row => row.stage)).toEqual([undefined, "review", "merge"]);
		const change = {
			protocol: 2,
			kind: "delta",
			version: "v2",
			base: seed.version,
			set: seed.open,
			remove: [],
			counts: {},
		};
		expect(parseItemsV2Reply({ ...feed, since: seed.version }, change)).toEqual(change);
		// v0.18.68 validates status strictly but strips unknown row fields.
		const previous = z.array(
			z.object({
				id: z.string(),
				status: z.enum(["planned", "working", "waiting", "needs_you", "done", "canceled"]),
			}),
		);
		expect(previous.parse(seed.open)).toEqual(rows.map(({ id, status }) => ({ id, status })));
		expect(previous.safeParse([...seed.open, { id: "bad", status: "review" }]).success).toBe(false);
		expect(() => parseItemsV2Reply(feed, { ...seed, open: [{ ...seed.open[0], status: "merge" }] })).toThrow();
		for (const stage of ["review", "merge"]) {
			const state = old([{ ...rows[0], stage }]);
			expect(parseItemsV2Reply(detail, projectLegacyItemsV2(detail, state)).item.stage).toBe(stage);
		}
	});

	it("negotiates read receipts only from a versioned base (#1098)", () => {
		const seed = {
			protocol: 2,
			kind: "seed",
			version: "room.1",
			open: [],
			bots: [],
			counts: {},
			roomSeenDelta: true,
		};
		expect(parseItemsV2Reply(feed, seed)).toEqual(seed);
		const request = { ...feed, since: seed.version, roomSeenDelta: true } as const;
		expect(ItemsV2RequestSchema.parse(request)).toEqual(request);
		expect(ItemsV2RequestSchema.safeParse({ ...feed, roomSeenDelta: true }).success).toBe(false);
		const delta = {
			protocol: 2,
			kind: "delta",
			base: seed.version,
			version: "room.2",
			set: [],
			remove: [],
			counts: {},
			roomSeen: [{ id: "one", seq: 8 }],
		};
		expect(parseItemsV2Reply(request, delta)).toEqual(delta);
		expect(() => parseItemsV2Reply(request, { ...delta, roomSeen: [{ id: "one", seq: -1 }] })).toThrow();
	});

	it("keeps only the worker identity, state and live meter in a botRates reply", () => {
		const request = { protocol: 2, action: "botRates", bot: bot.id } as const;
		expect(ItemsV2RequestSchema.parse(request)).toEqual(request);
		expect(ItemsV2RequestSchema.safeParse({ ...request, device: "other" }).success).toBe(false);
		const live = { phase: "responding", elapsed: 1234, tokensPerSecond: 37.5, estimatedRate: true };
		const worker = { session: "/s", device: "other", state: "working", itemId: "i1", live };
		const report = { protocol: 2, bot: bot.id, workers: [worker] };
		expect(parseItemsV2Reply(request, report)).toEqual(report);
		expect(() => parseItemsV2Reply(request, { ...report, bot: "another" })).toThrow();
		for (const bad of [{ elapsed: -1 }, { tokensPerSecond: -1 }, { estimatedRate: "yes" }]) {
			expect(() => parseItemsV2Reply(request, { ...report, workers: [{ ...worker, live: bad }] })).toThrow();
		}
		const full = {
			...worker,
			title: "Work",
			cwd: "/work",
			branch: null,
			since: at,
			live: { ...live, tool: "shell", model: "provider/id", usageTotal: 1234 },
		};
		const raw = { version: "old.1", state: { bots: [{ ...bot, workers: [full] }], items: [] } };
		expect(projectLegacyItemsV2(request, raw)).toEqual({ ...report, legacy: true });
		const home = projectLegacyItemsV2({ ...request, action: "botHome" }, raw);
		expect(parseItemsV2Reply(request, home)).toEqual({ ...report, legacy: true });
	});

	it("keeps individual check receipts on details only, including superseded results and their report", () => {
		const evidence = [
			{ report: "m1", source: "review", command: "inspect", status: "unknown", generation: 0 },
			{
				report: "m1",
				source: "check",
				command: "lint",
				status: "stale",
				generation: 1,
				fingerprint: "old",
				run: "r1",
				doneMeans: "lint passes",
				passed: true,
			},
		];
		const events = [{ id: 1, actor: "bot", at, kind: "worker", report: "m1" }];
		const state = old([{ ...item(1), events, evidence }]);
		const reply = parseItemsV2Reply(detail, projectLegacyItemsV2(detail, state));
		expect(reply.item.evidence).toEqual(evidence);
		expect(reply.events).toEqual(events);
		expect(projectLegacyItemsV2(page, state).closed[0]).not.toHaveProperty("evidence");
		for (const bad of [{ source: "other" }, { status: "ok" }, { generation: -1 }]) {
			const changed = { ...reply.item, evidence: [{ ...evidence[0], ...bad }] };
			expect(() => parseItemsV2Reply(detail, { ...reply, item: changed })).toThrow();
		}
	});

	it("preserves serving speed and startup on paired replies without requiring them from old hosts", () => {
		const home = { protocol: 2, action: "botHome", bot: bot.id } as const;
		const compact = { ...home, action: "itemsLive" } as const;
		const live = [{ item: "i1", model: "openai/gpt-5.4", speed: "fast" }];
		const worker = { session: "a", title: "", cwd: "/w", branch: null, since: at, state: "working" };
		const workers = [
			worker,
			{ ...worker, session: "b", startup: "starting", reviewer: true },
			{ ...worker, session: "c", live: { speed: "ultrafast", model: "openai/gpt-5.4" } },
		];
		const reply = { ...projectLegacyItemsV2(home, old([])), live, workers };
		expect(parseItemsV2Reply(home, reply)).toMatchObject({ live, workers });
		expect(parseItemsV2Reply(compact, { protocol: 2, live }).live).toEqual(live);
		expect(() => parseItemsV2Reply(home, { ...reply, live: [{ item: "i1", speed: "unknown" }] })).toThrow();
	});

	it("projects only the last valid approval from a legacy detail into a paired summary", () => {
		const pass = { report: "one", source: "review", command: "APPROVE", status: "passed", generation: 1 };
		const rows = [
			{ ...item(1), evidence: [pass], status: "working" },
			{ ...item(2), evidence: [pass, { ...pass, report: "two", status: "failed" }], status: "working" },
			{ ...item(3), status: "planned", startup: "queued" },
		];
		const seed = parseItemsV2Reply(feed, projectLegacyItemsV2(feed, old(rows)));
		if (seed.kind !== "seed") throw new Error("Expected seed");
		expect(seed.open.find(row => row.id === "i1")?.reviewPassed).toBe(true);
		expect(seed.open.find(row => row.id === "i2")?.reviewPassed).toBeUndefined();
		expect(seed.open.find(row => row.id === "i3")?.startup).toBe("queued");
		expect(seed.open.every(row => !("evidence" in row))).toBe(true);
	});

	it("restores observed worker links in a cached itemsFeed seed and botHome (#943)", () => {
		const worker = { session: "old", title: "", cwd: "/w", branch: null, since: at, state: "idle" };
		const workers = [
			worker,
			...["opened", "handed", "observed"].map(origin => ({ ...worker, session: origin, origin })),
		];
		const seed = { ...projectLegacyItemsV2(feed, old([])), bots: [{ ...bot, workers }] };
		expect(parseItemsV2Reply(feed, JSON.parse(JSON.stringify(seed)))).toEqual(seed);
		const request = { protocol: 2, action: "botHome", bot: bot.id } as const;
		const home = { ...projectLegacyItemsV2(request, old([])), workers };
		expect(parseItemsV2Reply(request, home).workers).toEqual(workers);
		expect(() => parseItemsV2Reply(request, { ...home, workers: [{ ...worker, origin: "invalid" }] })).toThrow();
	});

	it("puts a question's pictures, sent beside it for older computers, back into it", () => {
		const image = (name: string) => ({ name, url: `momo-image:${"a".repeat(64)}` });
		const { links: _links, events: _events, ...base } = item(1);
		const row = {
			...base,
			status: "needs_you",
			touched: 1,
			askedAt: null,
			sessionLinks: [],
			lastEvent: 1,
			othersLast: 0,
		};
		const decision = { question: "Which?", options: [] };
		const question = { text: "Two things", options: [], id: 1, decisions: [decision, decision] };
		const shown = (extra: object) => {
			const seed = {
				protocol: 2,
				kind: "seed",
				version: "r.1",
				bots: [bot],
				counts: {},
				open: [{ ...row, ...extra }],
			};
			const reply = parseItemsV2Reply(feed, seed);
			// A saved seed reads the same again.
			expect(parseItemsV2Reply(feed, reply)).toEqual(reply);
			return reply.kind === "seed" ? reply.open[0] : undefined;
		};
		const questionImages = [[image("a.png")], [], [image("b.png")]];
		expect(shown({ question, questionImages })).toEqual({
			...row,
			question: {
				...question,
				images: [image("a.png")],
				decisions: [decision, { ...decision, images: [image("b.png")] }],
			},
		});
		expect(shown({ question })).toEqual({ ...row, question });
	});

	it("keeps a bot's replacement IDs in a current seed and accepts one without them (#881)", () => {
		const seed = projectLegacyItemsV2(feed, old([]));
		expect(parseItemsV2Reply(feed, seed)).toEqual(seed);
		const changed = { ...seed, bots: [{ ...bot, sessions: ["thread_B"], sessionAliases: { thread_A: "thread_B" } }] };
		expect(parseItemsV2Reply(feed, changed)).toEqual(changed);
	});

	it("keeps registered chat titles in a paired host seed (#882)", () => {
		const seed = projectLegacyItemsV2(feed, old([]));
		const changed = { ...seed, bots: [{ ...bot, sessions: ["thread_B"], sessionTitles: { thread_B: "계획 검토" } }] };
		expect(parseItemsV2Reply(feed, changed)).toEqual(changed);
	});

	it("keeps what a bot runs on for the first frame, without a backend it does not know (#1028)", () => {
		const seed = projectLegacyItemsV2(feed, old([]));
		const runs = {
			backend: { kind: "provider_cli", provider: "claude_code" },
			modelId: "claude-opus-5-5",
			effort: "high",
		};
		const parsed = (value: unknown) => parseItemsV2Reply(feed, { ...seed, bots: [{ ...bot, runs: value }] });
		expect(parsed(runs)).toEqual({ ...seed, bots: [{ ...bot, runs }] });
		expect(parsed({ ...runs, backend: { kind: "from-a-newer-host" } })).toMatchObject({ bots: [{ id: bot.id }] });
	});

	it("keeps known usage and drops new fields from snapshots, updates and live activity", () => {
		const seed = projectLegacyItemsV2(feed, old([{ ...item(1), status: "working", usageTotal: 42 }]));
		if (seed.kind !== "seed") throw new Error("expected seed");
		const open = [{ ...seed.open[0], usageBreakdown: { input: 10 } }];
		const counts = { one: { ...seed.counts.one, waitingCount: 2 } };
		expect(parseItemsV2Reply(feed, { ...seed, revision: 2, open, counts })).toEqual(seed);
		const delta = {
			protocol: 2,
			kind: "delta",
			base: seed.version,
			version: "v2.1",
			set: seed.open,
			counts: seed.counts,
			remove: [],
		};
		expect(parseItemsV2Reply({ ...feed, since: seed.version }, { ...delta, set: open, counts, revision: 3 })).toEqual(
			delta,
		);
		const request = { protocol: 2, action: "itemsLive", bot: bot.id } as const;
		const live = (usageTotal: unknown) => ({ protocol: 2, live: [{ item: "i1", usageTotal, newRate: 10 }] });
		expect(parseItemsV2Reply(request, live(42))).toEqual({ protocol: 2, live: [{ item: "i1", usageTotal: 42 }] });
		expect(() => parseItemsV2Reply(request, live(-1))).toThrow();
	});

	it("keeps a group's computer, members by computer, read mark, chains, files and cards, and reads one without them", () => {
		const plain = {
			id: "r1",
			name: "Crew",
			members: ["one"],
			replyMode: "bot:one",
			createdAt: "2026-12-01T00:00:00Z",
			lastSeq: 1,
			seen: {},
			threads: {},
			messages: [{ id: "m1", seq: 1, at: "now", author: "owner", name: "", text: "", turns: [], hops: 0 }],
		};
		const attachments = [{ name: "a.png", path: "r1/u1/a.png", mimeType: "image/png", size: 3 }];
		const uiMessages = [
			{
				version: "1.0",
				createSurface: {
					surfaceId: "scene",
					components: [{ id: "root", component: "Model3D", url: "C:/game/a.glb" }],
				},
			},
		];
		const shared = {
			...plain,
			device: "mini",
			roster: [
				{ id: "one", name: "One" },
				{ id: "far", name: "Far", device: "mini" },
			],
			ownerSeen: 1,
			messages: [
				{ ...plain.messages[0], root: 1, attachments },
				{ ...plain.messages[0], id: "m2", seq: 2, root: 1, author: "far", name: "Far", uiMessages, uiInRoom: true },
				{ ...plain.messages[0], id: "m3", seq: 3, author: "far", text: "A🍑B", uiMessages, uiOffsets: [3] },
				{
					...plain.messages[0],
					id: "m4",
					seq: 4,
					author: "far",
					text: "Sent",
					relay: { direction: "outgoing", peer: "Guest" },
				},
			],
			lastSeq: 4,
		};
		const seed = {
			protocol: 2,
			kind: "seed",
			version: "v.1",
			open: [],
			counts: {},
			bots: [],
			rooms: [plain, shared],
		};
		expect(parseItemsV2Reply(feed, seed)).toEqual(seed);
	});

	it("strips additions to returned cursors without allowing them in requests", () => {
		const next = { at: 100, number: 2, extra: "new" };
		const reply = parseItemsV2Reply(page, { protocol: 2, closed: [], closedTotal: 1, next });
		expect(reply.next).toEqual({ at: 100, number: 2 });
		expect(ItemsV2RequestSchema.safeParse({ ...page, before: reply.next }).success).toBe(true);
		expect(ItemsV2RequestSchema.safeParse({ ...page, before: next }).success).toBe(false);
	});

	it("only accepts an empty confirmation or a known refusal for an individual change", () => {
		expect(ItemChangeResultSchema.parse({})).toEqual({});
		const refusal = { refused: "question_changed" };
		expect(ItemChangeResultSchema.parse(refusal)).toEqual(refusal);
		for (const reply of [{ ok: false, error: "failed" }, { bots: [], items: [], rooms: [] }, { revision: 3 }]) {
			expect(ItemChangeResultSchema.safeParse(reply).success).toBe(false);
		}
	});

	it("discards extra batch receipt fields while checking the committed versions", () => {
		const batch = (version: unknown) => ({
			revision: 3,
			itemBatchResult: { ids: ["i1"], changed: [{ id: "i1", version, usageTotal: 42 }], count: 1, refused: null },
		});
		expect(ItemChangeResultSchema.parse(batch(2))).toEqual({
			itemBatchResult: { ids: ["i1"], changed: [{ id: "i1", version: 2 }], refused: null },
		});
		expect(ItemChangeResultSchema.safeParse(batch("2")).success).toBe(false);
		expect(ItemChangeResultSchema.safeParse({ state: { items: [] } }).success).toBe(false);
	});
});

describe("previous host item projection", () => {
	it("drops notification fields in both older host formats without losing pending questions", () => {
		const previousBot = {
			...bot,
			quiet: ["permission", "failed"],
			notifications: true,
			notificationSound: null,
			webPush: {},
			notifyOnError: true,
		};
		const pending = { ...item(1), status: "needs_you" };
		const raw = old([pending]);
		const expected = projectLegacyItemsV2(feed, raw);
		expect(projectLegacyItemsV2(feed, { ...raw, state: { ...raw.state, bots: [previousBot] } })).toEqual(expected);
		expect(parseItemsV2Reply(feed, { ...expected, bots: [previousBot] })).toEqual(expected);
		expect(expected).toMatchObject({ kind: "seed", bots: [bot], open: [{ status: "needs_you" }] });
	});

	it("links a worker to its item only on the computer the link means (#762)", () => {
		const here = { session: "/s/a.jsonl", title: "", cwd: "/w", branch: null, since: at, state: "idle" };
		const there = { ...here, device: "mini", tabId: "t-there" };
		const home = (links: { kind: string; ref: string }[]) =>
			projectLegacyItemsV2(
				{ protocol: 2, action: "botHome", bot: bot.id },
				{ version: "old.1", state: { bots: [{ ...bot, workers: [there, here] }], items: [{ ...item(1), links }] } },
			).workers.map(worker => worker.itemId);
		expect(home([{ kind: "session", ref: here.session }])).toEqual([undefined, "i1"]);
		expect(home([{ kind: "session", ref: there.tabId }])).toEqual(["i1", undefined]);
	});

	it("keeps unseen and ask times from the returned tail but not its bodies in a seed", () => {
		const ask = { id: 77, kind: "asked", actor: "bot", text: "Should I proceed?", at };
		const raw = old([
			{
				...item(1),
				status: "needs_you",
				description: "detail only",
				question: { id: 77, text: ask.text, options: [] },
				links: [{ kind: "session", ref: "chat2" }],
				events: [ask, { id: 80, kind: "commented", actor: "owner", at, text: "comments stay in detail" }],
			},
		]);
		const seed = projectLegacyItemsV2(feed, raw);
		expect(seed.kind).toBe("seed");
		if (seed.kind !== "seed") throw new Error("expected seed");
		expect(seed.open[0]).toMatchObject({
			othersLast: 77,
			lastEvent: 80,
			askedAt: Date.parse(at),
			sessionLinks: ["chat2"],
		});
		expect(seed.open[0]).not.toHaveProperty("description");
		expect(seed.open[0]).not.toHaveProperty("events");
		expect(parseItemsV2Reply(feed, seed)).toEqual(seed);
		expect(projectLegacyItemsV2({ ...feed, since: seed.version }, raw)).toEqual({
			protocol: 2,
			legacy: true,
			kind: "delta",
			base: seed.version,
			version: seed.version,
			counts: {},
			set: [],
			remove: [],
		});
	});
	it("keeps tied archive pages exclusive and finds the only unread row on the last page", () => {
		const rows = Array.from({ length: 101 }, (_, i) => item(i + 1));
		const raw = old([{ ...rows[0], events: [{ id: 19, kind: "made", actor: "bot", at }] }, ...rows.slice(1)]);
		const first = projectLegacyItemsV2(page, raw);
		expect(first.closed.map(i => i.number)).toEqual(
			rows
				.slice(51)
				.reverse()
				.map(i => i.number),
		);
		expect(first.next).toEqual({ at: Date.parse(at), number: 52 });
		const second = projectLegacyItemsV2({ ...page, before: first.next! }, raw);
		expect(second.next?.number).toBe(2);
		const last = projectLegacyItemsV2({ ...page, before: second.next! }, raw);
		expect(last.closed.map(i => i.number)).toEqual([1]);
		expect(last.next).toBeNull();
		const unread = projectLegacyItemsV2({ ...page, unreadSince: 18 }, raw);
		expect(unread).toMatchObject({ closedTotal: 101, unreadTotal: 1, next: null, closed: [{ number: 1 }] });
	});
	it("uses append position, not event id, and confirms only the exact owner request", () => {
		const raw = old([
			{
				...item(1),
				events: [
					{ id: 70, at, actor: "bot", kind: "asked" },
					{ id: 10, at, actor: "owner", kind: "answered", question: 70, request: "retry" },
					{ id: 30, at, actor: "bot", kind: "commented", request: "not-owner" },
				],
			},
		]);
		const reply = projectLegacyItemsV2({ ...detail, afterEvent: 70 }, raw);
		expect(reply.events.map(e => e.id)).toEqual([10, 30]);
		expect(reply.asks.map(e => e.id)).toEqual([70]);
		expect(projectLegacyItemsV2({ ...receipt, question: 70 }, raw).outcome).toBe("answered");
		expect(projectLegacyItemsV2({ ...receipt, question: 30 }, raw).outcome).toBe("unknown");
		expect(projectLegacyItemsV2({ ...receipt, requestId: "not-owner" }, raw).outcome).toBe("unknown");
		expect(() => projectLegacyItemsV2({ ...detail, beforeEvent: 900 }, raw)).toThrow();
		expect(() => projectLegacyItemsV2({ ...detail, bot: "elsewhere" }, raw)).toThrow();
	});
	it("keeps archived session links in order without sending unrelated links or history", () => {
		const linked = { protocol: 2, action: "itemsLinked", bot: bot.id, sessions: ["session"] } as const;
		const request = { ...linked, sessions: [...linked.sessions] };
		const raw = old([
			{
				...item(2),
				links: [
					{ kind: "url", ref: "session" },
					{ kind: "session", ref: "session" },
				],
			},
			item(3),
		]);
		const result = projectLegacyItemsV2(request, raw);
		expect(result.links).toEqual([{ session: "session", number: 2, title: "Item 2", doneId: "i2" }]);
		expect(() => parseItemsV2Reply({ ...request, sessions: ["different"] }, result)).toThrow();
	});
	it("refuses a nested host or mixed batch operation on the compact write channel", () => {
		const change = { action: "itemBatch", requestId: "retry", ids: ["i1"], status: "working" };
		expect(ItemChangeRequestSchema.parse(change)).toEqual(change);
		expect(ItemChangeRequestSchema.safeParse({ ...change, device: "elsewhere" }).success).toBe(false);
		expect(ItemChangeRequestSchema.safeParse({ ...change, snoozeUntil: null }).success).toBe(false);
	});
	it("rejects writes, route injection, mixed cursors and replies for another base or item", () => {
		for (const raw of [
			{ ...feed, action: "delete" },
			{ ...feed, device: "other" },
			{ ...detail, beforeEvent: 2, afterEvent: 0 },
		])
			expect(ItemsV2RequestSchema.safeParse(raw).success).toBe(false);
		expect(() =>
			parseItemsV2Reply(
				{ ...feed, since: "new.3" },
				{ protocol: 2, kind: "delta", base: "old.3", version: "old.4", set: [], remove: [], counts: {} },
			),
		).toThrow();
		const reply = projectLegacyItemsV2(detail, old([item(1)]));
		expect(() => parseItemsV2Reply({ ...detail, id: 2 }, reply)).toThrow();
	});
	it("accepts paired hosts that still send routine ownership and discards the retired field", () => {
		const request = { protocol: 2, action: "botHome", bot: bot.id } as const;
		const routines = [null, "lookAround", "tidy"].map((own, index) => ({
			id: String(index),
			name: "Daily",
			state: "scheduled",
			next: null,
			own,
		}));
		const reply = parseItemsV2Reply(request, {
			protocol: 2,
			bot: bot.id,
			workers: [],
			live: [],
			routines,
			identity: { soulExists: true, memoryExists: false },
		});
		expect(reply.routines).toEqual(routines.map(({ own: _own, ...row }) => row));
	});
	it("parses botHome backgroundTasks and defaults legacy projections to an empty array", () => {
		const request = { protocol: 2, action: "botHome", bot: bot.id } as const;
		const parsed = parseItemsV2Reply(request, {
			protocol: 2,
			bot: bot.id,
			workers: [],
			live: [],
			routines: [],
			backgroundTasks: [
				{ id: "job:bot1:push", title: "git push origin dev", kind: "terminal", startedAtMs: 1_765_000_010_000 },
				{ id: "schedule:gh", title: "GitHub Actions 감시", kind: "schedule" },
			],
			identity: { specialty: null, soulExists: true, memoryExists: false },
		});
		expect(parsed.backgroundTasks).toEqual([
			{ id: "job:bot1:push", title: "git push origin dev", kind: "terminal", startedAtMs: 1_765_000_010_000 },
			{ id: "schedule:gh", title: "GitHub Actions 감시", kind: "schedule" },
		]);
		// Older paired host without backgroundTasks still parses cleanly.
		const withoutBg = parseItemsV2Reply(request, {
			protocol: 2,
			bot: bot.id,
			workers: [],
			live: [],
			routines: [],
			identity: { specialty: null, soulExists: false, memoryExists: false },
		});
		expect(withoutBg.backgroundTasks).toBeUndefined();
		// Invalid kind is rejected.
		expect(() =>
			parseItemsV2Reply(request, {
				protocol: 2,
				bot: bot.id,
				workers: [],
				live: [],
				routines: [],
				backgroundTasks: [{ id: "x", title: "x", kind: "invalid" }],
				identity: { specialty: null, soulExists: false, memoryExists: false },
			}),
		).toThrow();
		// Legacy host projection returns an empty array.
		const legacy = projectLegacyItemsV2(request, old([item(1)]));
		expect(legacy.backgroundTasks).toEqual([]);
	});

	it("reads a host's ended questions, drops only the rows it cannot read, and finds none on a previous host", () => {
		const request = { protocol: 2, action: "questionHistory" } as const;
		expect(ItemsV2RequestSchema.safeParse({ ...request, before: { at: 5, number: 1 } }).success).toBe(true);
		expect(ItemsV2RequestSchema.safeParse({ ...request, device: "x" }).success).toBe(false);
		const row = {
			key: "owner/ask:1",
			source: "ask",
			title: "Work",
			question: { text: "Ship it?", options: ["Yes"] },
			outcome: "answered",
			answer: "Yes",
			at: 5,
		};
		const reply = parseItemsV2Reply(request, {
			protocol: 2,
			history: [
				{ ...row, later: true },
				{ ...row, source: "poll" },
				{ ...row, outcome: "merged" },
				{ ...row, source: "item" },
				null,
			],
			next: { at: 5, number: 9 },
		});
		expect(reply.history).toEqual([row]);
		expect(reply.next).toEqual({ at: 5, number: 9 });
		expect(projectLegacyItemsV2(request, old([]))).toEqual({ protocol: 2, legacy: true, history: [], next: null });
	});
});
