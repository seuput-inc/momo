/**
 * Whether a stored bot feed or item page (this page's own snapshots) still has the shape its readers draw. The schemas
 * of `shared/items-v2.ts` answer the same question, but they bring zod onto the first screen (about 90 KB minified,
 * scripts/check-main-bundle.ts) and the stored feed is read before the first frame, so a chunk of its own cannot
 * wait for them. `cached-items.test.ts` damages every field of full samples and holds this to the schemas' verdicts.
 *
 * Unlike the schemas this neither limits a key's length nor drops unknown fields: the cache holds what this app wrote.
 */
import { DIRECT_API_PROVIDERS, PROVIDER_CLI_KINDS } from "../../shared/agent-backends";
import {
	BOT_WORKER_ORIGINS,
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
	WORKER_STARTS,
} from "../../shared/bots";
import type { ItemsV2Reply, ItemsV2Request } from "../../shared/items-v2";
import { SPEED_MODES } from "../../shared/orchestration";
import { APPROVAL_MODES } from "../../shared/tool-approval";

type Check = (value: unknown) => boolean;
type Fields = Record<string, Check>;

const text: Check = value => typeof value === "string";
const key: Check = value =>
	typeof value === "string" && value !== "" && value === value.trim() && !/\p{Cc}/u.test(value);
const flag: Check = value => typeof value === "boolean";
const num: Check = value => Number.isFinite(value);
const int: Check = value => Number.isSafeInteger(value);
const nat: Check = value => int(value) && (value as number) >= 0;
const positive: Check = value => int(value) && (value as number) > 0;
const is =
	(...allowed: readonly unknown[]): Check =>
	value =>
		allowed.includes(value);
const maybe =
	(check: Check): Check =>
	value =>
		value === undefined || check(value);
const orNull =
	(check: Check): Check =>
	value =>
		value === null || check(value);
const list =
	(check: Check): Check =>
	value =>
		Array.isArray(value) && value.every(check);
const isRecord = (value: unknown): value is Record<string, unknown> =>
	typeof value === "object" && value !== null && !Array.isArray(value);
const map =
	(check: Check, name: Check = text): Check =>
	value =>
		isRecord(value) && Object.entries(value).every(([field, entry]) => name(field) && check(entry));
const shape =
	(fields: Fields): Check =>
	value =>
		isRecord(value) && Object.keys(fields).every(field => fields[field]?.(value[field]));
const every =
	(...checks: Check[]): Check =>
	value =>
		checks.every(check => check(value));

const maybeText = maybe(text);
const maybeNat = maybe(nat);
const maybeFlag = maybe(flag);
const maybeTrue = maybe(is(true));
const texts = list(text);
const meta: Fields = { protocol: is(2), legacy: maybeTrue };
const cursor = orNull(shape({ at: int, number: positive }));
const usage: Fields = { usageTotal: maybeNat };
const images = maybe(list(shape({ name: text, url: text })));
const question = shape({
	text,
	options: texts,
	id: maybe(positive),
	recommended: maybeNat,
	images,
	decisions: maybe(list(shape({ question: text, options: texts, recommended: maybeNat, multi: maybeFlag, images }))),
});
const startup = maybe(is(...WORKER_STARTS));
const row: Fields = {
	...usage,
	startup,
	reviewPassed: maybeTrue,
	landing: maybe(is(...ITEM_LANDINGS)),
	activeWorkers: maybe(nat),
	workerPresence: maybe(is(...ITEM_WORKER_PRESENCE)),
	id: key,
	bot: key,
	number: positive,
	session: text,
	title: text,
	status: is(...ITEM_STATUSES),
	stage: maybe(is(...ITEM_STAGES)),
	version: nat,
	createdAt: text,
	updatedAt: text,
	question: maybe(question),
	wait: maybe(shape({ text, until: maybeText, at: maybeText })),
	closedAt: maybeText,
	closed: maybe(num),
	snoozedUntil: maybeText,
	after: maybeText,
	afterNumber: maybe(positive),
	stale: maybeFlag,
	limitUntil: maybeText,
	project: maybeText,
	projectFolder: maybeText,
	projectDevice: maybeText,
};
const summary = shape({
	...row,
	touched: num,
	askedAt: orNull(int),
	sessionLinks: texts,
	live: maybeTrue,
	workerDone: maybeTrue,
	lastEvent: nat,
	othersLast: nat,
});
const closed: Check = value => isRecord(value) && (value.status === "done" || value.status === "canceled");
const worker = shape({
	session: text,
	device: maybeText,
	origin: maybe(is(...BOT_WORKER_ORIGINS)),
	openedBySession: maybeText,
	title: text,
	cwd: text,
	branch: orNull(text),
	worktree: maybe(orNull(text)),
	since: text,
	state: is("working", "idle", "closed"),
	startup,
	tabId: maybeText,
	throwaway: maybeFlag,
	itemId: maybeText,
	itemNumber: maybe(positive),
	itemTitle: maybeText,
	holdsItem: maybeTrue,
	reviewer: maybeTrue,
	live: maybe(
		shape({
			...usage,
			tokensPerSecond: maybe(every(num, value => (value as number) >= 0)),
			estimatedRate: maybeFlag,
			tool: maybeText,
			detail: maybeText,
			phase: maybeText,
			model: maybeText,
			speed: maybe(is(...SPEED_MODES)),
			progress: maybeText,
			elapsed: maybeNat,
		}),
	),
});
const bot = shape({
	id: key,
	name: text,
	folder: text,
	home: orNull(text),
	chatHome: maybeText,
	legacyPeerRequest: maybeText,
	sessions: texts,
	paused: flag,
	model: orNull(text),
	autoApprove: flag,
	reach: texts,
	staleDays: orNull(num),
	createdAt: text,
	itemReceipts: maybeTrue,
	chatApproval: maybe(orNull(is(...APPROVAL_MODES))),
	allPaired: maybeFlag,
	workers: maybe(list(worker)),
	workerLinks: maybe(list(shape({ session: text, openedBySession: text, tabId: maybeText }))),
	skillProjects: maybe(texts),
	hostMcp: maybe(orNull(texts)),
	launch: maybe(texts),
	specialty: maybeText,
	itemsSeen: maybeNat,
	firstRun: maybeFlag,
	peerPending: maybe(is("home", "kickoff", "limit")),
	kickoffs: maybe(texts),
	kickoffSilent: maybeFlag,
});
const room = shape({
	id: key,
	device: maybe(key),
	name: text,
	members: texts,
	roster: maybe(list(shape({ id: key, name: text, device: maybe(key) }))),
	ownerSeen: maybeNat,
	replyMode: value =>
		value === "all" || value === "mentions" || (typeof value === "string" && value.startsWith("bot:")),
	createdAt: text,
	lastSeq: nat,
	seen: map(nat),
	threads: map(text),
	messages: list(
		shape({
			id: text,
			seq: nat,
			at: text,
			author: text,
			name: text,
			text,
			uiMessages: maybe(Array.isArray),
			uiOffsets: maybe(list(nat)),
			uiInRoom: maybeTrue,
			relay: maybe(shape({ direction: is("incoming", "outgoing"), peer: text })),
			turns: list(
				shape({
					bot: text,
					name: text,
					state: is("asked", "replied", "passed", "stopped", "failed"),
					at: text,
					error: maybeText,
					delivered: maybeFlag,
				}),
			),
			hops: nat,
			root: maybeNat,
			attachments: maybe(list(shape({ name: text, path: text, mimeType: text, size: nat }))),
		}),
	),
});
const event: Fields = {
	id: positive,
	at: text,
	actor: is(...ITEM_EVENT_ACTORS),
	kind: is(...ITEM_EVENT_KINDS),
	text: maybeText,
	from: maybeText,
	note: maybeText,
	field: maybe(is("title", "description", "doneMeans")),
	before: maybeText,
	after: maybeText,
	request: maybeText,
	report: maybeText,
	question: maybe(positive),
	early: maybeFlag,
	link: maybeText,
	state: maybeText,
};
const REPLIES = {
	itemsFeed: shape({
		...meta,
		kind: is("seed"),
		version: key,
		open: list(every(summary, value => !closed(value))),
		counts: map(shape({ openCount: nat, closedTotal: nat, archiveRevision: nat }), key),
		bots: list(bot),
		remote: maybe(list(shape({ device: key, name: text, online: flag }))),
		rooms: maybe(list(room)),
	}),
	itemsLinked: shape({
		...meta,
		links: list(shape({ session: key, number: positive, title: text, doneId: maybe(key) })),
	}),
	itemsPage: shape({
		...meta,
		closed: list(every(summary, closed)),
		closedTotal: nat,
		doneTotal: maybeNat,
		next: cursor,
		unreadTotal: maybeNat,
	}),
	itemDetail: shape({
		...meta,
		item: shape({
			...row,
			touched: maybe(num),
			description: maybeText,
			doneMeans: maybeText,
			evidence: maybe(
				list(
					shape({
						report: text,
						source: is(...ITEM_EVIDENCE_SOURCES),
						command: text,
						status: is(...ITEM_EVIDENCE_STATUSES),
						generation: nat,
						passed: maybeFlag,
						fingerprint: maybeText,
						doneMeans: maybeText,
						run: maybeText,
					}),
				),
			),
			closeNote: maybeText,
			links: list(
				shape({ kind: is(...ITEM_LINK_KINDS), ref: text, title: maybeText, state: maybe(is(...ITEM_LINK_STATES)) }),
			),
		}),
		events: list(shape(event)),
		asks: list(shape({ ...event, kind: is("asked") })),
		beforeEvent: orNull(positive),
		afterEvent: orNull(positive),
	}),
};
const isCached = (action: ItemsV2Request["action"]): action is keyof typeof REPLIES => Object.hasOwn(REPLIES, action);

const backend: Check = value =>
	isRecord(value) &&
	(value.kind === "omp" ||
		(value.kind === "provider_cli" && is(...PROVIDER_CLI_KINDS)(value.provider)) ||
		(value.kind === "direct_api" && is(...DIRECT_API_PROVIDERS)(value.provider)));
const runs = shape({ backend: maybe(backend), modelId: text, subProvider: maybeText, effort: maybeText });

/** One damaged link, or a backend this Momo does not know, costs a bot that field, never the bot or the whole cache. */
function mended(value: Record<string, unknown>): Record<string, unknown> {
	const next = { ...value };
	if (!runs(next.runs)) delete next.runs;
	for (const [field, entry] of [
		["sessionAliases", key],
		["sessionTitles", text],
	] as const) {
		const links = next[field];
		if (isRecord(links))
			next[field] = Object.fromEntries(Object.entries(links).filter(([from, to]) => key(from) && entry(to)));
		else delete next[field];
	}
	return next;
}

/** `raw` as the answer to `request`, or undefined when it is damaged, answers another request or is never cached. */
export function cachedItemsReply<R extends ItemsV2Request>(request: R, raw: unknown): ItemsV2Reply<R> | undefined {
	if (!isCached(request.action) || !REPLIES[request.action](raw)) return undefined;
	const reply = raw as ItemsV2Reply<Extract<ItemsV2Request, { action: keyof typeof REPLIES }>>;
	if ("links" in reply) {
		if (request.action !== "itemsLinked" || reply.links.some(link => !request.sessions.includes(link.session)))
			return undefined;
	} else if ("closed" in reply) {
		if (request.action !== "itemsPage" || reply.closed.some(item => item.bot !== request.id)) return undefined;
	} else if ("item" in reply) {
		if (request.action !== "itemDetail" || reply.item.bot !== request.bot) return undefined;
		if ((typeof request.id === "string" ? reply.item.id : reply.item.number) !== request.id) return undefined;
	} else if ("bots" in reply)
		return { ...reply, bots: reply.bots.map(mended) } as ItemsV2Reply<ItemsV2Request> as ItemsV2Reply<R>;
	return reply as ItemsV2Reply<R>;
}
