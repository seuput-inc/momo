import { z } from "zod/mini";
import { BackendIdSchema } from "./agent-backends-schema";
import {
	BOT_WORKER_ORIGINS,
	type BotsState,
	type BotWorker,
	ITEM_EVENT_ACTORS,
	ITEM_EVENT_KINDS,
	ITEM_EVIDENCE_SOURCES,
	ITEM_EVIDENCE_STATUSES,
	ITEM_LANDINGS,
	ITEM_LINK_KINDS,
	ITEM_LINK_STATES,
	ITEM_STAGES,
	ITEM_STATUSES,
	ITEM_WORKER_PRESENCE,
	ITEMS_LINKED_MAX,
	type Item,
	linkedWorkerIndex,
	type RemoteBots,
	reviewPassed,
	WORKER_STARTS,
} from "./bots";
import { activityAt, othersLast } from "./item-activity";
import { SpeedModeSchema } from "./orchestration-schema";
import { APPROVAL_MODES } from "./tool-approval";

const text = z.string();
const optionalText = z.optional(text);
const texts = z.array(text);
const nat = z.int().check(z.nonnegative());
const positive = z.int().check(z.positive());
const number = positive.check(z.maximum(0xffff_ffff));
const boundedKey = (max: number) =>
	text.check(
		z.minLength(1),
		z.maxLength(max),
		z.refine(s => s === s.trim() && !/\p{Cc}/u.test(s)),
	);
const key = boundedKey(256);
export const ItemsV2DeviceSchema = z.nullable(key);
const requestId = key.check(z.refine(s => s.length <= 200));
const batch = { action: z.literal("itemBatch"), ids: z.array(key).check(z.minLength(1)), requestId };
export const ItemChangeRequestSchema = z.union([
	z.strictObject({ action: z.literal("itemsOpened"), id: key }),
	z.strictObject({ ...batch, status: z.enum(ITEM_STATUSES), wait: optionalText, note: optionalText }),
	z.strictObject({ ...batch, snoozeUntil: z.nullable(text) }),
	z
		.strictObject({
			action: z.literal("item"),
			id: z.optional(key),
			ids: z.optional(z.array(key).check(z.minLength(1))),
			requestId: z.optional(requestId),
			status: z.optional(z.enum(ITEM_STATUSES)),
			wait: optionalText,
			note: optionalText,
			comment: optionalText,
			snoozeUntil: z.optional(z.nullable(text)),
			answer: z.optional(
				z.strictObject({ text: optionalText, choice: z.optional(nat), question: z.optional(positive) }),
			),
		})
		.check(z.refine(r => (r.id === undefined) !== (r.ids === undefined))),
]);
// An individual write succeeds with exactly {}. Only a recognizable batch receipt can carry extensions.
const refused = z.optional(z.literal("question_changed"));
export const ItemChangeResultSchema = z.union([
	z.strictObject({ refused }),
	z.object({
		state: z.optional(z.never()),
		refused,
		itemBatchResult: z.object({
			ids: texts,
			changed: z.array(z.object({ id: key, version: nat })),
			refused: z.nullable(text),
		}),
	}),
]);
const sessionKey = boundedKey(32768);
const protocol = z.literal(2);
const cursorFields = { at: z.int(), number };
export const ItemsV2RequestSchema = z.discriminatedUnion("action", [
	z
		.strictObject({
			protocol,
			action: z.literal("itemsFeed"),
			since: z.optional(key),
			roomSeenDelta: z.optional(z.literal(true)),
		})
		.check(z.refine(r => !r.roomSeenDelta || r.since !== undefined)),
	z.strictObject({
		protocol,
		action: z.literal("itemsLinked"),
		bot: key,
		sessions: z.array(sessionKey).check(z.minLength(1), z.maxLength(ITEMS_LINKED_MAX)),
	}),
	/** What the workers of a bot's items in progress do now (#109): read from their host each time, never cached. */
	z.strictObject({ protocol, action: z.literal("itemsLive"), bot: key }),
	/** The work rail reads only the session meters, once a second while workers run. */
	z.strictObject({ protocol, action: z.literal("botRates"), bot: key }),
	/** Host-authoritative bot Home snapshot (workers + live activity + routines + identity) (#140). */
	z.strictObject({ protocol, action: z.literal("botHome"), bot: key }),
	z.strictObject({
		protocol,
		action: z.literal("itemsPage"),
		id: key,
		before: z.optional(z.strictObject(cursorFields)),
		unreadSince: z.optional(nat),
	}),
	z
		.strictObject({
			protocol,
			action: z.literal("itemDetail"),
			bot: key,
			id: z.union([key, number]),
			beforeEvent: z.optional(positive),
			afterEvent: z.optional(nat),
		})
		.check(z.refine(r => r.beforeEvent === undefined || r.afterEvent === undefined)),
	z.strictObject({
		protocol,
		action: z.literal("itemReceipt"),
		bot: key,
		id: key,
		requestId,
		question: z.optional(positive),
	}),
	/** The host's own questions that ended, newest first: each host answers for itself alone. */
	z.strictObject({
		protocol,
		action: z.literal("questionHistory"),
		before: z.optional(z.strictObject(cursorFields)),
	}),
]);
export type ItemsV2Request = z.infer<typeof ItemsV2RequestSchema>;
const meta = { protocol, legacy: z.optional(z.literal(true)) };
const image = z.object({ name: text, url: text });
const images = z.optional(z.array(image));
const question = z.object({
	text,
	options: texts,
	id: z.optional(positive),
	recommended: z.optional(nat),
	decisions: z.optional(
		z.array(
			z.object({
				question: text,
				options: texts,
				recommended: z.optional(nat),
				multi: z.optional(z.boolean()),
				images,
			}),
		),
	),
	images,
});
// Keep the numeric total in cached archive pages. Snapshot scrubbing omits keys containing "token".
const tokenMeter = {
	usageTotal: z.optional(nat),
	tokensPerSecond: z.optional(z.number().check(z.nonnegative())),
	estimatedRate: z.optional(z.boolean()),
};
const startup = z.optional(z.enum(WORKER_STARTS));
const fields = {
	usageTotal: tokenMeter.usageTotal,
	startup,
	reviewPassed: z.optional(z.literal(true)),
	landing: z.optional(z.enum(ITEM_LANDINGS)),
	activeWorkers: z.optional(nat),
	workerPresence: z.optional(z.enum(ITEM_WORKER_PRESENCE)),
	stage: z.optional(z.enum(ITEM_STAGES)),
	id: key,
	bot: key,
	number,
	session: text,
	title: text,
	status: z.enum(ITEM_STATUSES),
	version: nat,
	createdAt: text,
	updatedAt: text,
	question: z.optional(question),
	wait: z.optional(z.object({ text, until: optionalText, at: optionalText })),
	closedAt: optionalText,
	closed: z.optional(z.number()),
	snoozedUntil: optionalText,
	/** The item of the same bot this one waits for (its id) and its number: its worker starts once that one is done. */
	after: optionalText,
	afterNumber: z.optional(number),
	stale: z.optional(z.boolean()),
	limitUntil: optionalText,
	/** The project its work runs in, by the name the sidebar shows. Absent without one, and from older hosts. */
	project: optionalText,
	/** That project's folder and the paired computer that has it (absent: the item's own), for its picture. */
	projectFolder: optionalText,
	projectDevice: optionalText,
};
const link = z.object({
	kind: z.enum(ITEM_LINK_KINDS),
	ref: text,
	title: optionalText,
	state: z.optional(z.enum(ITEM_LINK_STATES)),
});
const evidence = z.object({
	report: text,
	source: z.enum(ITEM_EVIDENCE_SOURCES),
	command: text,
	status: z.enum(ITEM_EVIDENCE_STATUSES),
	generation: nat,
	passed: z.optional(z.boolean()),
	fingerprint: optionalText,
	doneMeans: optionalText,
	run: optionalText,
});
const details = z.object({
	...fields,
	holderSession: z.optional(z.nullable(text)),
	live: z.optional(z.literal(true)),
	workerDone: z.optional(z.literal(true)),
	touched: z.optional(z.number()),
	description: optionalText,
	doneMeans: optionalText,
	evidence: z.optional(z.array(evidence)),
	closeNote: optionalText,
	links: z.array(link),
});
const event = z.object({
	id: positive,
	at: text,
	actor: z.enum(ITEM_EVENT_ACTORS),
	kind: z.enum(ITEM_EVENT_KINDS),
	text: optionalText,
	from: optionalText,
	note: optionalText,
	field: z.optional(z.enum(["title", "description", "doneMeans"])),
	before: optionalText,
	after: optionalText,
	request: optionalText,
	report: optionalText,
	question: z.optional(positive),
	early: z.optional(z.boolean()),
	link: optionalText,
	state: optionalText,
});
const summaryRow = z.object({
	...fields,
	touched: z.number(),
	askedAt: z.nullable(z.int()),
	sessionLinks: texts,
	live: z.optional(z.literal(true)),
	workerDone: z.optional(z.literal(true)),
	lastEvent: nat,
	othersLast: nat,
	/** A question's pictures travel beside it (`summary` in `queries.rs`): its words' own, then each decision's. */
	questionImages: z.optional(z.array(z.array(image))),
});
const summary = z.pipe(
	summaryRow,
	z.transform(({ questionImages, ...row }) => {
		if (!row.question || !questionImages) return row;
		const [own = [], ...each] = questionImages;
		const { decisions } = row.question;
		return {
			...row,
			question: {
				...row.question,
				...(own.length > 0 && { images: own }),
				...(decisions && {
					decisions: decisions.map((one, at) => (each[at]?.length ? { ...one, images: each[at] } : one)),
				}),
			},
		};
	}),
);
export type ItemSummary = z.infer<typeof summary>;
export type ListedItem = (ItemSummary | Item) & { device?: string };
export type ListedBotsState = Omit<BotsState, "items" | "remote"> & {
	items: ListedItem[];
	remote?: (Omit<RemoteBots, "items"> & { items: ListedItem[] })[];
};
const isClosed = (row: { status: string }) => row.status === "done" || row.status === "canceled";
const open = summary.check(z.refine(r => !isClosed(r)));
const counts = z.record(key, z.object({ openCount: nat, closedTotal: nat, archiveRevision: nat }));
const activity = {
	...tokenMeter,
	tool: optionalText,
	detail: optionalText,
	model: optionalText,
	speed: z.optional(SpeedModeSchema),
	elapsed: z.optional(nat),
};
const workerLive = z.object({ ...activity, phase: optionalText, progress: optionalText });
const worker = z.object({
	session: text,
	device: optionalText,
	origin: z.optional(z.enum(BOT_WORKER_ORIGINS)),
	openedBySession: optionalText,
	title: text,
	cwd: text,
	branch: z.nullable(text),
	worktree: z.optional(z.nullable(text)),
	since: text,
	state: z.enum(["working", "idle", "closed"]),
	startup,
	tabId: optionalText,
	throwaway: z.optional(z.boolean()),
	itemId: optionalText,
	itemNumber: z.optional(number),
	itemTitle: optionalText,
	holdsItem: z.optional(z.literal(true)),
	reviewer: z.optional(z.literal(true)),
	live: z.optional(workerLive),
});
const rateWorker = z.extend(z.pick(worker, { session: true, device: true, state: true, itemId: true }), {
	live: z.optional(z.pick(workerLive, { phase: true, elapsed: true, tokensPerSecond: true, estimatedRate: true })),
});
export type RateWorker = z.infer<typeof rateWorker>;
// One damaged link in a saved seed must not discard the bot or the whole launch cache.
const sessionMap = (valueSchema: typeof sessionKey | typeof text) =>
	z.transform((value: unknown): Record<string, string> | undefined => {
		if (!value || typeof value !== "object" || Array.isArray(value)) return;
		return Object.fromEntries(
			Object.entries(value).filter(
				([from, to]) => sessionKey.safeParse(from).success && valueSchema.safeParse(to).success,
			),
		);
	});
// Nor may a backend this Momo does not know.
const botRuns = z.catch(
	z.optional(
		z.object({
			backend: z.optional(BackendIdSchema),
			modelId: text,
			subProvider: optionalText,
			effort: optionalText,
		}),
	),
	undefined,
);
const bot = z.object({
	id: key,
	name: text,
	folder: text,
	home: z.nullable(text),
	chatHome: optionalText,
	legacyPeerRequest: optionalText,
	sessions: texts,
	sessionAliases: z.optional(sessionMap(sessionKey)),
	sessionTitles: z.optional(sessionMap(text)),
	paused: z.boolean(),
	model: z.nullable(text),
	runs: botRuns,
	autoApprove: z.boolean(),
	reach: texts,
	staleDays: z.nullable(z.number()),
	createdAt: text,
	itemReceipts: z.optional(z.literal(true)),
	chatApproval: z.optional(z.nullable(z.enum(APPROVAL_MODES))),
	allPaired: z.optional(z.boolean()),
	workers: z.optional(z.array(worker)),
	workerLinks: z.optional(z.array(z.object({ session: text, openedBySession: text, tabId: optionalText }))),
	skillProjects: z.optional(texts),
	hostMcp: z.optional(z.nullable(texts)),
	launch: z.optional(texts),
	specialty: optionalText,
	itemsSeen: z.optional(nat),
	firstRun: z.optional(z.boolean()),
	peerPending: z.optional(z.enum(["home", "kickoff", "limit"])),
	kickoffs: z.optional(texts),
	kickoffSilent: z.optional(z.boolean()),
});
const room = z.object({
	id: key,
	device: z.optional(key),
	name: text,
	members: texts,
	roster: z.optional(z.array(z.object({ id: key, name: text, device: z.optional(key) }))),
	ownerSeen: z.optional(nat),
	replyMode: z.union([z.enum(["all", "mentions"]), z.templateLiteral(["bot:", text])]),
	createdAt: text,
	lastSeq: nat,
	seen: z.record(text, nat),
	threads: z.record(text, text),
	messages: z.array(
		z.object({
			id: text,
			seq: nat,
			at: text,
			author: text,
			name: text,
			text,
			uiMessages: z.optional(z.array(z.unknown())),
			uiOffsets: z.optional(z.array(nat)),
			uiInRoom: z.optional(z.literal(true)),
			relay: z.optional(z.object({ direction: z.enum(["incoming", "outgoing"]), peer: text })),
			turns: z.array(
				z.object({
					bot: text,
					name: text,
					state: z.enum(["asked", "replied", "passed", "stopped", "failed"]),
					at: text,
					error: optionalText,
					delivered: z.optional(z.boolean()),
				}),
			),
			hops: nat,
			root: z.optional(nat),
			attachments: z.optional(z.array(z.object({ name: text, path: text, mimeType: text, size: nat }))),
		}),
	),
});
const seed = z.object({
	...meta,
	kind: z.literal("seed"),
	version: key,
	open: z.array(open),
	counts,
	bots: z.array(bot),
	remote: z.optional(z.array(z.object({ device: key, name: text, online: z.boolean() }))),
	rooms: z.optional(z.array(room)),
	roomSeenDelta: z.optional(z.literal(true)),
});
const delta = z.object({
	...meta,
	kind: z.literal("delta"),
	base: key,
	version: key,
	set: z.array(open),
	remove: z.array(key),
	counts,
	roomSeen: z.optional(z.array(z.object({ id: key, seq: nat }))),
});
export const QUESTION_OUTCOMES = ["answered", "self_decided", "withdrawn", "canceled", "expired"] as const;
const historyFields = {
	/** One name for a question wherever it is read: its host's own id, then its key there. */
	key: sessionKey,
	/** The item's or session's title, or who asked for access. */
	title: text,
	question,
	outcome: z.enum(QUESTION_OUTCOMES),
	/** `self_decided`: the deciding bot's name; absent when another session's agent decided. */
	decidedBy: optionalText,
	/** The answer's words, or why it ended without one. */
	answer: optionalText,
	/** Each answer of a session's several questions, in their order. */
	answers: z.optional(texts),
	/** A yes or no. */
	confirmed: z.optional(z.boolean()),
	askedAt: z.optional(z.int()),
	/** When it stopped waiting. */
	at: z.int(),
};
const historyChat = { session: optionalText, cwd: optionalText };
const historyBot = { bot: key, botName: optionalText };
const historyRow = z.discriminatedUnion("source", [
	z.object({ ...historyFields, ...historyChat, ...historyBot, source: z.literal("item"), item: key, number }),
	z.object({ ...historyFields, ...historyChat, source: z.literal("ask") }),
	z.object({ ...historyFields, ...historyChat, source: z.literal("approval") }),
	z.object({ ...historyFields, ...historyChat, ...historyBot, source: z.literal("access"), service: optionalText }),
]);
export type EndedQuestion = z.infer<typeof historyRow>;
// A row a newer host words in a way this Momo does not know costs that row, never the page.
const historyRows = z.pipe(
	z.array(z.unknown()),
	z.transform(rows =>
		rows.flatMap(row => {
			const known = historyRow.safeParse(row);
			return known.success ? [known.data] : [];
		}),
	),
);
const reply = {
	itemsFeed: z.discriminatedUnion("kind", [seed, delta]),
	itemsLinked: z.object({
		...meta,
		links: z.array(z.object({ session: sessionKey, number, title: text, doneId: z.optional(key) })),
	}),
	itemsLive: z.object({
		...meta,
		live: z.array(z.object({ ...activity, item: key })),
	}),
	botRates: z.object({ ...meta, bot: key, workers: z.array(rateWorker) }),
	botHome: z.object({
		...meta,
		bot: key,
		activeWorkers: z.optional(nat),
		workers: z.array(worker),
		live: z.array(z.extend(workerLive, { item: key, session: optionalText })),
		routines: z.array(
			// Older paired hosts send an extra ownership field on every routine.
			z.object({
				id: key,
				name: text,
				state: z.enum(["failed", "running", "paused", "scheduled"]),
				next: z.nullable(text),
			}),
		),
		backgroundTasks: z.optional(
			z.array(
				z.object({
					id: key,
					title: text,
					kind: z.enum(["terminal", "schedule", "task"]),
					startedAtMs: z.optional(nat),
				}),
			),
		),
		identity: z.object({
			specialty: z.optional(z.nullable(text)),
			soulExists: z.boolean(),
			memoryExists: z.boolean(),
		}),
	}),
	itemsPage: z.object({
		...meta,
		closed: z.array(summary.check(z.refine(isClosed))).check(z.maxLength(50)),
		closedTotal: nat,
		/** Excludes canceled rows. Older hosts only provide the combined total. */
		doneTotal: z.optional(nat),
		next: z.nullable(z.object(cursorFields)),
		unreadTotal: z.optional(nat),
	}),
	itemDetail: z.object({
		...meta,
		item: details,
		events: z.array(event).check(z.maxLength(50)),
		asks: z.array(event.check(z.refine(e => e.kind === "asked"))).check(z.maxLength(50)),
		beforeEvent: z.nullable(positive),
		afterEvent: z.nullable(positive),
	}),
	itemReceipt: z.object({
		...meta,
		outcome: z.enum(["answered", "commented", "changed", "question_changed", "unknown"]),
	}),
	questionHistory: z.object({ ...meta, history: historyRows, next: z.nullable(z.object(cursorFields)) }),
};
type Replies = { [K in keyof typeof reply]: z.infer<(typeof reply)[K]> };
export type ItemsV2Reply<R extends ItemsV2Request = ItemsV2Request> = Replies[R["action"]];

export function parseItemsV2Reply<R extends ItemsV2Request>(request: R, raw: unknown): ItemsV2Reply<R> {
	const result = reply[request.action].parse(raw);
	if (
		"links" in result &&
		(request.action !== "itemsLinked" || result.links.some(l => !request.sessions.includes(l.session)))
	)
		throw new Error("Linked item scope mismatch");
	if ("kind" in result && result.kind === "delta" && (request.action !== "itemsFeed" || result.base !== request.since))
		throw new Error("Item feed base mismatch");
	if ("closed" in result && (request.action !== "itemsPage" || result.closed.some(r => r.bot !== request.id)))
		throw new Error("Item page scope mismatch");
	if (
		"item" in result &&
		(request.action !== "itemDetail" ||
			result.item.bot !== request.bot ||
			(typeof request.id === "string" ? result.item.id : result.item.number) !== request.id)
	)
		throw new Error("Item detail scope mismatch");
	if ("bot" in result && (!("bot" in request) || result.bot !== request.bot))
		throw new Error("Bot home scope mismatch");
	return result as ItemsV2Reply<R>;
}

const legacyItem = z.extend(details, { events: z.array(event) });
const legacyShare = z.object({
	version: key,
	state: z.object({
		bots: z.array(
			z.omit(bot, {
				launch: true,
				skillProjects: true,
				hostMcp: true,
				legacyPeerRequest: true,
				chatHome: true,
			}),
		),
		items: z.array(legacyItem),
	}),
});
type LegacyItem = z.infer<typeof legacyItem>;
function summarize({
	links,
	events,
	description: _description,
	doneMeans: _doneMeans,
	evidence,
	closeNote: _closeNote,
	...row
}: LegacyItem): ItemSummary {
	const asked =
		row.question &&
		events.findLast(e => e.kind === "asked" && (row.question?.id === undefined || row.question.id === e.id));
	let lastEvent = 0;
	for (const e of events) lastEvent = Math.max(lastEvent, e.id);
	const at = asked ? Date.parse(asked.at) : NaN;
	const live = links.some(l => l.kind === "session" && (l.state === "working" || l.state === "waiting"));
	const workerDone =
		row.status === "working" &&
		!live &&
		links.some(l => l.kind === "session" && l.state === "done") &&
		events.some(e => e.kind === "worker" && e.state === "done");
	return {
		...row,
		touched: row.touched ?? (Date.parse(row.updatedAt) || 0),
		askedAt: Number.isFinite(at) ? at : null,
		sessionLinks: links.filter(l => l.kind === "session").map(l => l.ref),
		...(live ? { live: true as const } : {}),
		...(workerDone ? { workerDone: true as const } : {}),
		...(row.status === "working" && reviewPassed({ evidence }) && { reviewPassed: true as const }),
		lastEvent,
		othersLast: othersLast(events),
	};
}

/** A previous host exposes only its retained rows. Absence there is not proof that a write failed. */
export function projectLegacyItemsV2<R extends ItemsV2Request>(r: R, raw: unknown, now = Date.now()): ItemsV2Reply<R> {
	const {
		version: source,
		state: { bots, items },
	} = legacyShare.parse(raw);
	const flags = { protocol: 2, legacy: true } as const;
	let value: Replies[keyof Replies];
	if (r.action === "itemsFeed") {
		const version = `v1:${source}`;
		if (r.since === version)
			value = { ...flags, kind: "delta", base: version, version, set: [], remove: [], counts: {} };
		else {
			const revision = Number(source.split(".").at(-1));
			const counts: z.infer<typeof seed>["counts"] = Object.create(null);
			const open: ItemSummary[] = [];
			for (const bot of bots)
				counts[bot.id] = {
					openCount: 0,
					closedTotal: 0,
					archiveRevision: Number.isSafeInteger(revision) && revision >= 0 ? revision : 0,
				};
			for (const row of items) {
				const count = counts[row.bot];
				if (!count) throw new Error("Item belongs to an unknown bot");
				if (isClosed(row)) count.closedTotal++;
				else {
					count.openCount++;
					open.push(summarize(row));
				}
			}
			value = { ...flags, kind: "seed", version, open, counts, bots };
		}
	} else if (r.action === "itemsLinked") {
		if (!bots.some(b => b.id === r.bot)) throw new Error("Bot not found");
		const sessions = new Set(r.sessions);
		value = {
			...flags,
			links: items
				.filter(i => i.bot === r.bot)
				.flatMap(i =>
					i.links
						.filter(l => l.kind === "session" && sessions.has(l.ref))
						.map(l => ({
							session: l.ref,
							number: i.number,
							title: i.title,
							...(i.status === "done" && { doneId: i.id }),
						})),
				),
		};
	} else if (r.action === "questionHistory") {
		value = { ...flags, history: [], next: null };
	} else if (r.action === "itemsLive") {
		// A previous host says nothing of what its workers do now; the rows keep their word.
		value = { ...flags, live: [] };
	} else if (r.action === "botHome" || r.action === "botRates") {
		const found = bots.find(b => b.id === r.bot);
		if (!found) throw new Error("Bot not found");
		const meant = linkedWorkerIndex(found.workers ?? []);
		const newest = new Map<BotWorker, { id: string; number: number; title: string }>();
		for (const row of items) {
			if (row.bot !== r.bot) continue;
			for (const l of row.links) {
				if (l.kind !== "session") continue;
				for (const worker of meant(l.ref, row.id)) {
					const prev = newest.get(worker);
					if (!prev || row.number > prev.number)
						newest.set(worker, { id: row.id, number: row.number, title: row.title });
				}
			}
		}
		const workers = (found.workers ?? []).map(w => {
			const linked = newest.get(w);
			return linked
				? {
						...w,
						itemId: w.itemId ?? linked.id,
						itemNumber: w.itemNumber ?? linked.number,
						itemTitle: w.itemTitle ?? linked.title,
					}
				: w;
		});
		if (r.action === "botRates") return parseItemsV2Reply(r, { ...flags, bot: r.bot, workers });
		value = {
			...flags,
			bot: r.bot,
			workers,
			live: [],
			routines: [],
			backgroundTasks: [],
			identity: { specialty: found.specialty ?? null, soulExists: false, memoryExists: false },
		};
	} else if (r.action === "itemsPage") {
		if (!bots.some(b => b.id === r.id)) throw new Error("Bot not found");
		const filtered = items.filter(i => i.bot === r.id && isClosed(i)).map(summarize);
		const seen = r.unreadSince,
			end = r.before;
		const ordered = filtered
			.filter(i => seen === undefined || i.othersLast > seen)
			.map(item => ({ item, at: activityAt(item, now) }))
			.sort((a, b) => b.at - a.at || b.item.number - a.item.number);
		const page = ordered
			.filter(p => !end || p.at < end.at || (p.at === end.at && p.item.number < end.number))
			.slice(0, 51);
		value = {
			...flags,
			closed: page.slice(0, 50).map(p => p.item),
			closedTotal: filtered.length,
			doneTotal: filtered.filter(item => item.status === "done").length,
			next: page.length > 50 ? { at: page[49].at, number: page[49].item.number } : null,
			...(seen === undefined ? {} : { unreadTotal: ordered.length }),
		};
	} else {
		const row = items.find(i => i.bot === r.bot && (typeof r.id === "string" ? i.id : i.number) === r.id);
		if (!row) throw new Error("Item not found for this bot");
		if (r.action === "itemReceipt") {
			const saved = row.events.find(
				e =>
					e.actor === "owner" &&
					e.request === r.requestId &&
					(r.question === undefined || e.question === r.question) &&
					(e.kind === "answered" || e.kind === "commented"),
			);
			value = {
				...flags,
				outcome: saved?.kind === "answered" ? "answered" : saved?.kind === "commented" ? "commented" : "unknown",
			};
		} else {
			const { events: all, ...item } = row;
			const id = r.beforeEvent ?? r.afterEvent;
			const pos = id === undefined ? all.length : id === 0 ? -1 : all.findIndex(e => e.id === id);
			if (id !== undefined && id !== 0 && pos < 0) throw new Error("Invalid item event cursor");
			const from = r.afterEvent === undefined ? Math.max(0, pos - 50) : pos + 1;
			const end = r.afterEvent === undefined ? pos : Math.min(all.length, from + 50);
			const events = all.slice(from, end),
				visible = new Set(events.map(e => e.id)),
				references = new Set(events.map(e => e.question));
			value = {
				...flags,
				item,
				events,
				asks: all.filter(e => e.kind === "asked" && !visible.has(e.id) && references.has(e.id)),
				beforeEvent: from > 0 ? (events[0]?.id ?? null) : null,
				afterEvent: end < all.length ? (events.at(-1)?.id ?? null) : null,
			};
		}
	}
	return value as ItemsV2Reply<R>;
}
