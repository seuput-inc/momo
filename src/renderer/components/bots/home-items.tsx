/**
 * The rows of an Items list as a bot's Home draws them (`BotInspectorHome`), and what they are read from
 * (`useHomeItems`): one bot's open items in Home's order, the workers no item names and its done items. A group's list
 * (`rooms/RoomItems`) reads each member with it and draws the same rows, each with its bot's face and its project.
 */
import { ArrowUpRight, Square } from "lucide-react";
import { memo, useEffect, useMemo, useRef, useState } from "react";
import { useShallow } from "zustand/react/shallow";
import { type Bot, type BotWorker, itemsNeedingYou, linkedWorkerIndex, workerKey } from "../../../shared/bots";
import { activityAt } from "../../../shared/item-activity";
import type { ItemsV2Request, ListedItem } from "../../../shared/items-v2";
import { type HomeWorker, type ItemLiveLine, useBotHome } from "../../hooks/use-bot-home";
import { useWorkerLinks } from "../../hooks/use-item-links";
import { cx, formatElapsed, formatTokens } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { linkedItemTitle } from "../../lib/item-links";
import { useMinuteTick, useNowTick } from "../../lib/now-tick";
import { itemSessionRefs } from "../../lib/session-work";
import { itemCounts, itemEpoch, listedBotItems, syncBotFeed, useBotsStore } from "../../stores/bots";
import { cachedItemQuery, queryItems } from "../../stores/item-query";
import { Badge, IconButton, LinkButton, ListRow } from "../common";
import { oneLine } from "../layout/work-board/opened-children";
import { BotAvatar } from "./BotAvatar";
import { type HomeWork, homeItemOrder } from "./bot-home-order";
import { useBusy } from "./bot-kit";
import { roundedBotRate } from "./bot-rate";
import {
	type ItemWorkers,
	itemLive,
	itemWork,
	itemWorkerIndex,
	listedItemWork,
	NO_ITEM_WORKERS,
	rowSession,
	workerMark,
} from "./bot-view";
import { canOpenWorker, openBotWorker, stopBotWorker, workerDisplayTitle } from "./bot-workers";
import { ItemParticles } from "./ItemParticles";
import { ItemProjectMark } from "./items/ItemProjectMark";
import {
	ItemStatusIcon,
	ItemWorkBadge,
	WorkerStatusIcon,
	WorkerStoppedBadge,
	workerStateName,
} from "./items/ItemStatusIcon";
import { formatSnooze, isClosed, isSnoozed, itemGroupOf } from "./items/item-model";
import { type BoardWork, boardWork, displayStatus, itemReason, statusName, workerStopped } from "./items/item-status";
import { WorkerModel } from "./WorkerModel";

/** Done rows the Items section shows before the fold. */
export const RECENT_DONE = 3;

const NO_CLOSED_IDS: ReadonlySet<string> = new Set();
type ArchiveRequest = Extract<ItemsV2Request, { action: "itemsPage" }>;
interface DonePage {
	source: string;
	rows: ListedItem[];
	closedIds: ReadonlySet<string>;
	total?: number;
	next: ArchiveRequest["before"] | null;
}

/** Only fetch enough pages to fill the fold. Keep the cursor when opening it, including offline.
 * An older host without a separate done count needs the full walk to exclude canceled rows. */
function useDoneItems(
	bot: Bot,
	online: boolean,
	listed: readonly ListedItem[],
	source: string | null,
	expanded: boolean,
) {
	const [read, setRead] = useState<DonePage>();
	const { id, device } = bot;
	const current = read?.source === source ? read : undefined;
	useEffect(() => {
		if (source === null || current?.next === null) return;
		if (!expanded && current?.total !== undefined && current.rows.length >= Math.min(RECENT_DONE, current.total))
			return;
		let active = true;
		async function load(source: string) {
			const before = current?.next;
			const request: ArchiveRequest = { protocol: 2, action: "itemsPage", id, ...(before && { before }) };
			const page =
				cachedItemQuery(device ?? null, request) ?? (online && (await queryItems(device ?? null, request)));
			if (!page || !active) return;
			if (
				page.next &&
				before &&
				(page.next.at > before.at || (page.next.at === before.at && page.next.number >= before.number))
			)
				return;
			const rows = current ? [...current.rows] : [];
			const closedIds = new Set(current?.closedIds);
			for (const row of page.closed) {
				if (closedIds.has(row.id)) continue;
				closedIds.add(row.id);
				if (row.status === "done") rows.push(device ? { ...row, device } : row);
			}
			setRead({ source, rows, closedIds, total: page.next ? page.doneTotal : rows.length, next: page.next });
		}
		void load(source).catch(() => {});
		return () => {
			active = false;
		};
	}, [current, device, expanded, id, online, source]);
	return useMemo(() => {
		if (source !== null) return current ?? { rows: [], closedIds: NO_CLOSED_IDS, total: undefined };
		const now = Date.now();
		const rows = listed
			.filter(item => item.status === "done")
			.map(item => ({ item, at: activityAt(item, now) }))
			.sort((a, b) => b.at - a.at || b.item.number - a.item.number)
			.map(entry => entry.item);
		const closedIds = new Set(listed.filter(item => isClosed(item.status)).map(item => item.id));
		return { rows, closedIds, total: rows.length };
	}, [current, listed, source]);
}

/** A worktree branch's own name ("momo/agent/agent-72210c11" → "agent-72210c11"); the whole branch is the tooltip. */
const branchLeaf = (branch: string) => branch.slice(branch.lastIndexOf("/") + 1) || branch;

/** A worker's Open (local or paired host) and Stop (routed through `stopWorker` on its host). */
function WorkerActions({ bot, worker, online }: { bot: Bot; worker: BotWorker; online: boolean }) {
	const t = useT();
	const { stop, stopping } = useWorkerStop(worker, bot, online);
	return (
		<>
			{canOpenWorker(worker, bot) && (
				<IconButton
					className="text-(--sc-text-subtle)"
					icon={<ArrowUpRight />}
					label={t("bots.inspector.workerOpen")}
					onClick={() => openBotWorker(worker, bot)}
					size="sm"
				/>
			)}
			{stop && (
				<IconButton
					className="text-(--sc-text-subtle)"
					// Stop as the composer draws it: a small filled square, lighter than an outlined icon in a dense row.
					icon={
						<span className="flex">
							<Square aria-hidden className="size-2.5 fill-current" />
						</span>
					}
					label={t("bots.inspector.workerStop")}
					loading={stopping}
					onClick={stop}
					size="sm"
				/>
			)}
		</>
	);
}

function canStopWorker(worker: BotWorker, bot: Bot, online: boolean) {
	return (
		worker.state === "working" &&
		!worker.startup &&
		(online || !bot.device) &&
		Boolean(worker.tabId || worker.session)
	);
}

/** Stop for a worker at work on its host (local or paired peer) through `stopWorker`; `stopping` while the ask is out. */
function useWorkerStop(
	worker: BotWorker | undefined,
	bot: Bot,
	online: boolean,
): { stop: (() => void) | undefined; stopping: boolean } {
	const t = useT();
	const [stopping, run] = useBusy();
	if (!worker || !canStopWorker(worker, bot, online)) return { stop: undefined, stopping };
	return {
		stop: () => void run(() => stopBotWorker(worker, bot), t("bots.inspector.workerStopFailed")),
		stopping,
	};
}

/** Known active turn phases from `botHome` that map to dedicated status strings. */
const LIVE_PHASES: Record<string, true> = {
	starting: true,
	thinking: true,
	responding: true,
	tool_running: true,
	compacting: true,
	awaiting_approval: true,
	rate_limited: true,
	cancelling: true,
};

function phaseLabel(phase: string | undefined, t: ReturnType<typeof useT>): string | null {
	return phase && LIVE_PHASES[phase] ? t(`bots.inspector.phase.${phase}`) : null;
}

export function WorkerRow({
	bot,
	group = false,
	worker,
	itemTitle,
	online,
}: {
	bot: Bot;
	group?: boolean;
	worker: BotWorker;
	itemTitle?: string;
	online: boolean;
}) {
	const t = useT();
	const mark = workerMark(worker);
	const startup = mark === "starting" || mark === "queued";
	const working = worker.state === "working" && !startup;
	// Host-resolved item title first, then legacy item link, then session title (#71, #140).
	const title = workerDisplayTitle(worker, itemTitle, t("bots.chats.untitled"));
	const liveStep = working ? (callLine(worker.live) ?? phaseLabel(worker.live?.phase, t)) : null;
	const stateWord = liveStep ?? workerStateName(worker, t);
	const model = working && worker.live?.model;
	return (
		<li
			data-item-tone={mark}
			className="relative flex min-h-11 min-w-0 items-center gap-1 rounded-(--sc-radius-sm) px-2 py-1 hover:bg-(--sc-hover)"
			data-bot-worker={worker.state}
		>
			<span className="mr-1 flex w-(--sc-icon-md) shrink-0 justify-center text-sc-sm">
				<WorkerStatusIcon worker={worker} />
			</span>
			{group && <BotAvatar bot={bot} className="mr-1" size={16} />}
			<span className="min-w-0 flex-1">
				<span className="flex items-center gap-2">
					<span className="truncate text-sc-sm font-medium text-(--sc-text)">{title}</span>
					{worker.throwaway === true && (
						<Badge size="xs" variant="info">
							{t("bots.inspector.workerLookup")}
						</Badge>
					)}
				</span>
				<span
					className="mt-px flex min-w-0 items-center gap-1 whitespace-nowrap text-sc-xs text-(--sc-text-muted)"
					data-bot-worker-sub
				>
					<span className="truncate">{stateWord}</span>
					{stateWord && model ? " · " : null}
					{model ? (
						<span className="max-w-1/2 min-w-0 shrink-0 text-(--sc-text-subtle)">
							<WorkerModel model={model} speed={worker.live?.speed} />
						</span>
					) : null}
					{(stateWord || model) && worker.branch ? " · " : null}
					{worker.branch ? (
						<span className="truncate font-mono text-sc-2xs" title={worker.branch}>
							{branchLeaf(worker.branch)}
						</span>
					) : null}
				</span>
			</span>
			<WorkerActions bot={bot} online={online} worker={worker} />
		</li>
	);
}

/** A live poll changes workers much more often than the archive. Keep its links between polls. */
function itemLinks(items: readonly ListedItem[], done: readonly ListedItem[]) {
	const ids = new Set<string>();
	const refs: [ref: string, item: string][] = [];
	const open = new Map<ListedItem, readonly string[]>();
	for (const list of [items, done]) {
		for (const item of list) {
			ids.add(item.id);
			const links = itemSessionRefs(item);
			for (const ref of links) refs.push([ref, item.id]);
			if (!item.closedAt && !isClosed(item.status)) open.set(item, links);
		}
	}
	return { ids, refs, open };
}

/** Index the links once for sorting and rendering. An item can name several workers, and a worker
 * may match several rows. Prefer the last working match across all keys, then the last other match. */
function homeWorkers({ ids, refs, open }: ReturnType<typeof itemLinks>, workers: readonly HomeWorker[]) {
	const findWorker = itemWorkerIndex(workers);
	const linkedTo = linkedWorkerIndex(workers);
	const linked = new Map<ListedItem, ItemWorkers<HomeWorker>>();
	const drawn = new Set<BotWorker>(refs.flatMap(([ref, item]) => linkedTo(ref, item)));
	for (const [item, links] of open) {
		const found = findWorker(item, links);
		linked.set(item, found);
		for (const guest of found.guests) drawn.add(guest);
	}
	// Also hide the non-selected matches and those linked only to archived items.
	const unlinked = workers
		.filter(
			worker =>
				worker.state !== "closed" && !drawn.has(worker) && !(worker.itemId !== undefined && ids.has(worker.itemId)),
		)
		.reverse();
	const rank = (worker: BotWorker) => (worker.state === "working" ? 0 : worker.state === "idle" ? 1 : 2);
	unlinked.sort((a, b) => rank(a) - rank(b));
	return { linked, unlinked };
}

const GENERIC_PATH_ROOTS = new Set(["users", "home", "tmp", "var", "private", "opt", "etc"]);

function shortenPathToken(token: string): string | null {
	if (token.includes("://")) return null;
	const match = /^([("'[`<]*)(.*?)([)"'\]`>,;]*)$/.exec(token);
	if (!match) return null;
	const [, lead, core, trail] = match;
	const hasTraversal = core.startsWith("../") || core.startsWith("..\\");
	const hasHome = core.startsWith("~/") || core.startsWith("~\\");
	const hasDrive = /^[A-Za-z]:[/\\]/.test(core);
	const hasAbs = core.startsWith("/") && core.indexOf("/", 1) !== -1;
	const rawParts = core.split(/[/\\]+/).filter(Boolean);
	if (!hasTraversal && !hasHome && !hasDrive && !hasAbs && rawParts.length < 4) return null;
	const parts = rawParts.filter(part => part !== "." && part !== "..");
	if (parts.length === 0) return null;
	if (/^[A-Za-z]:$/.test(parts[0] ?? "")) parts.shift();
	if (parts.length > 2 && (parts[0]?.toLowerCase() === "users" || parts[0]?.toLowerCase() === "home")) {
		parts.splice(0, 2);
	}
	if (parts.length === 0) return null;
	const leaf = parts[parts.length - 1];
	const parent = parts.length >= 2 ? parts[parts.length - 2] : undefined;
	const short = parent && !GENERIC_PATH_ROOTS.has(parent.toLowerCase()) ? `${parent}/${leaf}` : leaf;
	return `${lead}${short}${trail}`;
}

function shortenPathsInText(text: string): string {
	const tokens = text.split(/\s+/);
	let changed = false;
	const out = tokens.map(token => {
		const shortened = shortenPathToken(token);
		if (shortened !== null) {
			changed = true;
			return shortened;
		}
		return token;
	});
	return changed ? out.join(" ") : text;
}

/** What a call works on, after its tool: "Bash · cargo test", shortening embedded `../` or absolute paths (#158). */
function callLine(line: Pick<ItemLiveLine, "tool" | "detail"> | undefined): string | null {
	if (!line?.tool) return null;
	let tool = line.tool.trim();
	let detail = line.detail?.trim() || undefined;
	const spaceAt = tool.search(/\s+/);
	if (spaceAt !== -1) {
		const head = tool.slice(0, spaceAt);
		const tail = tool.slice(spaceAt).trim();
		const shortenedTail = shortenPathToken(tail);
		if (shortenedTail !== null) {
			tool = head;
			detail ??= shortenedTail;
		} else {
			tool = shortenPathsInText(tool);
		}
	} else {
		tool = shortenPathToken(tool) ?? tool;
	}
	const cleanDetail = detail ? shortenPathsInText(detail) : undefined;
	return oneLine(cleanDetail ? `${tool} · ${cleanDetail}` : tool);
}

/** Keep the live rate beside the total even in the narrow inspector. */
function ItemTokens({ total, rate, estimated }: { total?: number; rate?: number; estimated?: boolean }) {
	const t = useT();
	return (
		<>
			{total != null && total > 0 && (
				<span
					className="shrink-0 whitespace-nowrap text-right text-(--sc-text-muted) tabular-nums @min-[320px]/item:min-w-[5.5ch]"
					data-inspector-item-tokens
					title={t("chat.meter.tokens", { tokens: total })}
				>
					{formatTokens(total)}
				</span>
			)}
			{rate !== undefined && (
				<span
					className="shrink-0 whitespace-nowrap text-right font-medium text-(--sc-text-secondary) tabular-nums @min-[320px]/item:min-w-[8ch]"
					data-inspector-item-rate
					title={estimated ? t("chat.meter.estimatedTitle") : undefined}
				>
					{t(estimated ? "modelPicker.speed" : "chat.meter.rate", estimated ? { value: rate } : { rate })}
				</span>
			)}
		</>
	);
}

/** A running clock from `since` ("3m 14s"), on the one tick every live clock shares. */
function Elapsed({ since }: { since: number }) {
	const now = useNowTick(true);
	return <span data-inspector-item-elapsed>{formatElapsed(Math.max(0, now - since))}</span>;
}

/** An item's number and title on one line. A narrow panel cuts the title; the number is never less than whole. */
function ItemName({ item }: { item: ListedItem }) {
	return (
		// A grid, whose narrowest width is its number's: a flex row would ask for all of the title too.
		<span className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-1" data-inspector-item-name>
			<span className="shrink-0 font-normal text-(--sc-text-muted) tabular-nums">#{item.number}</span>{" "}
			<span className="min-w-0 truncate">{item.title}</span>
		</span>
	);
}

/**
 * An item in progress, in two lines (#79, centralized in #140). Over: its mark, number and title, and at the end how
 * long it has run when measured by the host. Under the pointer that clock gives
 * its place to the worker's Open and Stop. Under: what the worker does now in one line (from the host's live snapshot)
 * and its plan's progress or its model. Setup, queue and pending review or merge show a badge without a clock.
 * While another session reviews that branch (#762) the row is that session's: a Reviewing badge by the title, then its
 * own call, model, clock, tokens, Open and Stop. Its verdict determines which badge follows. The row speaks for
 * one session (`rowSession`), however many work on the item: what it says is what its Stop ends.
 * While one is at work the row's background carries `ItemParticles`, a field
 * that moves by the row's tok/s and fills by its token total; a row ready to merge has none.
 */
function WorkingItemRow({
	bot,
	item,
	workers,
	work: session,
	line,
	fresh,
	online,
	actions,
	group,
	onOpen,
}: {
	bot: Bot;
	item: ListedItem;
	workers: ItemWorkers<HomeWorker>;
	work: HomeWork | undefined;
	line: ItemLiveLine | undefined;
	fresh: boolean;
	online: boolean;
	actions: boolean;
	group: boolean;
	onOpen: () => void;
}) {
	const t = useT();
	const work = boardWork(item, session);
	const pending = work === "review" || work === "merge" || work === "starting" || work === "queued";
	const reviewing = work === "reviewing";
	const { worker, live, alone } = rowSession(session, workers, line);
	const compactModel = live.model ? <WorkerModel model={live.model} speed={live.speed} /> : null;
	const name = `#${item.number} ${item.title}`;
	const atWork = worker?.state === "working";
	const idle = worker?.state === "idle" && !line;
	const sample = !pending && fresh ? live.tokensPerSecond : undefined;
	const rate = roundedBotRate(sample);
	const since = pending ? undefined : live.since;
	const status = pending || reviewing ? work : "working";
	const displayed = displayStatus(item.status, work, false, bot.paused);
	const stopped = workerStopped(item, displayed, work);
	const label = statusName(displayed, t);
	const reason = itemReason(item, work, bot.paused, t);
	const activity = pending
		? label
		: (callLine(live) ??
			phaseLabel(live.phase, t) ??
			reason ??
			(idle ? t("bots.workers.state.idle") : reviewing ? "" : label));
	const side = pending ? null : (live.progress ?? compactModel);
	const quick = actions && worker !== undefined && (canOpenWorker(worker, bot) || canStopWorker(worker, bot, online));
	// The item's total is all the work on it, so it is the row's only while one worker has it to itself: a reviewer, or
	// a worker beside one, counts its own, and none until the host read one.
	const total = reviewing
		? worker?.live?.usageTotal
		: alone || pending
			? Math.max(line?.usageTotal ?? live.usageTotal ?? 0, item.usageTotal ?? 0)
			: live.usageTotal;
	return (
		<li
			className="@container/item group/row relative isolate grid min-w-0 grid-cols-[auto_minmax(0,1fr)] items-center gap-x-2 rounded-(--sc-radius-sm) px-2 py-1.5 hover:bg-(--sc-hover)"
			data-item-tone={status}
			data-inspector-item-state={status}
			data-inspector-open-item={item.id}
		>
			{/* The field and elapsed clock belong only to work in progress. */}
			{!pending && !stopped && !reason && !idle && (
				<ItemParticles seed={item.id} tokens={total} tokensPerSecond={sample} />
			)}
			<span className="flex items-center gap-1.5">
				<ItemStatusIcon live={pending || atWork || line !== undefined || itemLive(item)} status={status} />
				{group && <BotAvatar bot={bot} size={16} />}
			</span>
			<span className="flex min-w-0 items-center gap-x-2 gap-y-0.5 @max-[230px]/item:flex-wrap">
				{/* The row's one click target: its `after` covers both lines; the controls sit above it. */}
				<LinkButton
					aria-description={label}
					className="min-w-min flex-1 text-sc-sm font-medium text-(--sc-text)! no-underline! after:absolute after:inset-0 after:rounded-(--sc-radius-sm)"
					data-row-hit=""
					onClick={onOpen}
					title={
						stopped && online
							? `${name} · ${t("bots.items.worker.stopped")}`
							: reason
								? `${name} · ${reason}`
								: name
					}
					tone="inherit"
				>
					<ItemName item={item} />
				</LinkButton>
				{reviewing && (
					// Beside the title, as in the Items list: the line under it stays whole for what the reviewer does. The
					// narrowest panel has no room for both, so there it takes a line of its own.
					<span className="flex shrink-0 @max-[230px]/item:order-last @max-[230px]/item:basis-full">
						<ItemWorkBadge label={label} status={status} />
					</span>
				)}
				{(since !== undefined || quick) && (
					// One cell for the clock and the actions that take its place: as wide as the wider, so nothing moves.
					<span className="grid h-lh shrink-0 content-center items-center justify-items-end text-sc-sm">
						{since !== undefined && (
							<span
								className={cx(
									"[grid-area:1/1] text-sc-xs text-(--sc-text-muted) tabular-nums",
									quick && "group-hover/row:invisible group-has-[:focus-visible]/row:invisible",
								)}
							>
								<Elapsed since={since} />
							</span>
						)}
						{quick && worker && (
							<span
								className={cx(
									"relative z-(--sc-z-raised) -mr-1.5 flex items-center gap-0.5 [grid-area:1/1]",
									since !== undefined &&
										"pointer-events-none opacity-0 transition-opacity duration-(--sc-duration-fast) group-hover/row:pointer-events-auto group-hover/row:opacity-100 group-has-[:focus-visible]/row:pointer-events-auto group-has-[:focus-visible]/row:opacity-100",
								)}
								data-inspector-item-actions
							>
								<WorkerActions bot={bot} online={online} worker={worker} />
							</span>
						)}
					</span>
				)}
			</span>
			{/* A group's row names a project too: in a narrow panel the line runs under the marks, its model without one. */}
			<span
				className={cx(
					"mt-0.5 flex min-w-0 items-center gap-0.5 text-sc-xs text-(--sc-text-muted) @min-[212px]/item:gap-1 @min-[240px]/item:gap-1.5 @min-[350px]/item:gap-2",
					side &&
						rate !== undefined &&
						"@max-[225px]/item:text-sc-2xs @max-[270px]/item:[&_[data-inspector-item-project]]:hidden",
					group ? "col-span-full @min-[350px]/item:col-start-2" : "col-span-full @min-[225px]/item:col-start-2",
				)}
			>
				{group && <ItemProject item={item} />}
				<span
					className={pending ? "min-w-max flex-1" : "min-w-[1em] flex-1 truncate"}
					data-inspector-item-activity
					title={stopped ? undefined : pending ? reason : activity}
				>
					{stopped ? (
						<WorkerStoppedBadge device={bot.device} />
					) : pending ? (
						<ItemWorkBadge label={activity} status={status} />
					) : (
						activity
					)}
					{pending && work === "merge" && reason && <span className="ml-1">{reason}</span>}
				</span>
				{side && (
					// What it does now is the line; a long model name gives way first.
					<span
						className={cx(
							"max-w-2/5 min-w-0 truncate text-right text-(--sc-text-secondary) tabular-nums @max-[240px]/item:[&_[data-provider-mark]]:hidden",
							group && "@max-[350px]/item:[&_[data-provider-mark]]:hidden",
						)}
						data-inspector-item-side
					>
						{side}
					</span>
				)}
				<ItemTokens total={total} rate={rate} estimated={live.estimatedRate} />
			</span>
		</li>
	);
}

/** The project an item's work runs in, its picture and its name, as a group's list names it: its members work in several. */
function ItemProject({ item }: { item: ListedItem }) {
	return item.project ? (
		// In a line with no room left the name gives way, never the picture.
		<span className="inline-flex min-w-(--sc-icon-sm) items-center gap-1" title={item.project}>
			<ItemProjectMark item={item} name={item.project} />
			<span className="max-w-24 min-w-0 truncate" data-inspector-item-project>
				{item.project}
			</span>
		</span>
	) : null;
}

// A live rate update for one worker must not render the rest of the list again.
const StaticItemRow = memo(function StaticItemRow({
	bot,
	item,
	group,
	work,
	worker,
	online,
	snoozed,
	onOpen,
}: {
	bot: Bot;
	item: ListedItem;
	work: BoardWork | undefined;
	worker?: BotWorker;
	online: boolean;
	snoozed: boolean;
	group: boolean;
	onOpen: (bot: Bot, item: ListedItem) => void;
}) {
	const t = useT();
	const status = displayStatus(item.status, work, snoozed, bot.paused);
	const closed = status === "done";
	const label = statusName(status, t);
	const reason = itemReason(item, work, bot.paused, t);
	const reminder =
		snoozed && item.snoozedUntil
			? t("bots.items.snooze.rowUntil", { when: formatSnooze(Date.parse(item.snoozedUntil), Date.now()) })
			: undefined;
	const detail = [reminder, reason, status === "waiting" && item.wait?.text].filter(Boolean).join(" · ");
	return (
		<li className="@container/item">
			<ListRow
				className="min-h-8"
				buttonProps={{ "aria-description": label }}
				actionsOnHover
				actions={
					worker && (canOpenWorker(worker, bot) || canStopWorker(worker, bot, online)) ? (
						<span className="flex items-center gap-0.5" data-inspector-item-actions>
							<WorkerActions bot={bot} online={online} worker={worker} />
						</span>
					) : undefined
				}
				description={detail || undefined}
				tooltip={detail || undefined}
				leading={
					<span className="flex items-center gap-1.5">
						<ItemStatusIcon live muted={snoozed} status={item.status === "needs_you" ? "needs_you" : status} />
						{group && <BotAvatar bot={bot} size={16} />}
					</span>
				}
				meta={
					<span className="flex items-center gap-2 text-sc-xs text-(--sc-text-muted)">
						{group && <ItemProject item={item} />}
						{label}
						<ItemTokens total={item.usageTotal} />
					</span>
				}
				onClick={() => onOpen(bot, item)}
				rowProps={closed ? { "data-inspector-done-item": item.id } : { "data-inspector-open-item": item.id }}
				size="sm"
				title={
					<span className={closed ? "text-(--sc-text-muted)" : undefined}>
						<ItemName item={item} />
					</span>
				}
				titleText={`#${item.number} ${item.title}`}
			/>
		</li>
	);
});

/** Everything `bot`'s Items list shows. `earlier`: also the done items behind the fold; `active`: the list is on screen. */
export function useHomeItems(bot: Bot, { active, earlier }: { active: boolean; earlier: boolean }) {
	const epoch = useBotsStore(() => itemEpoch(bot.device ?? null));
	// ItemFeed replaces individual slots in place. Snapshot this bot so changes to other bots skip Home.
	const items = useBotsStore(useShallow(s => listedBotItems(s.state, bot.device, bot.id).slice()));
	const counts = useBotsStore(() => itemCounts(bot.device, bot.id));
	const itemRev = useBotsStore(s => s.itemRevision(bot.device, bot.id));
	const online = useBotsStore(s => s.hostLive(bot.device));
	const archive = useDoneItems(
		bot,
		online,
		items,
		counts?.closedTotal ? JSON.stringify([bot.device, bot.id, epoch, counts.archiveRevision]) : null,
		earlier,
	);
	const closedIds = archive.closedIds;
	const staleOpenIds = useMemo(
		() =>
			items.filter(item => !item.closedAt && !isClosed(item.status) && closedIds.has(item.id)).map(item => item.id),
		[closedIds, items],
	);
	const open = items.filter(item => !item.closedAt && !isClosed(item.status) && !closedIds.has(item.id));
	const now = Date.now();
	useMinuteTick(active && open.some(item => isSnoozed(item, now)));
	const needs = itemsNeedingYou(open, null, now);
	const needed = new Set(needs);
	const unasked = open.filter(item => !needed.has(item));

	// Re-read this host's feed when Bot Home opens so a dropped push never leaves stale open items behind (#233).
	useEffect(() => {
		void bot.id;
		syncBotFeed(bot.device ?? null, false);
	}, [bot.device, bot.id]);

	const hasRunningWork =
		(bot.workers ?? []).some(worker => worker.state === "working") ||
		unasked.some(
			item =>
				item.status === "working" &&
				("events" in item ? item.links.some(link => link.kind === "session") : item.sessionLinks.length > 0),
		);
	const refreshKey = `${epoch ?? ""}:${itemRev}:${(bot.workers ?? []).map(w => `${w.session}:${w.state}:${w.startup ?? ""}`).join(",")}`;
	const home = useBotHome(bot, { online, active, hasRunningWork, refreshKey });
	// One state reads together (#323): what waits for its merge, what a worker is at, then the rest by status.
	const links = useMemo(() => itemLinks(items, archive.rows), [items, archive.rows]);
	const { linked, unlinked } = useMemo(() => homeWorkers(links, home.workers), [links, home.workers]);
	// A worker may belong to a done item behind the fold. Resolve those sessions together
	// from the host's link index, without fetching more pages or individual item histories.
	const partial = archive.total !== undefined && archive.total > archive.rows.length;
	const workerLinks = useWorkerLinks(bot, unlinked, partial);
	const archived = useMemo(() => {
		const ids = new Set<string>();
		const sessions = new Set<string>();
		if (partial)
			for (const link of workerLinks) {
				if (!link.doneId) continue;
				ids.add(link.doneId);
				// Under its worker's key (`useWorkerLinks`).
				sessions.add(link.session);
			}
		return { ids, sessions };
	}, [partial, workerLinks]);
	const unlinkedWorkers = unlinked.filter(worker => !archived.sessions.has(workerKey(worker)));
	const unlinkedTitle = (worker: BotWorker) => linkedItemTitle(workerLinks, workerKey(worker));
	const workersOf = (item: ListedItem) => linked.get(item) ?? NO_ITEM_WORKERS;
	const workOf = (item: ListedItem) =>
		listedItemWork(item, workersOf(item), home.liveByItem.get(item.id) ?? (home.authoritative ? false : undefined));
	const groupOf = (item: ListedItem) => itemGroupOf(item, now, workOf(item), bot.paused);
	// The archive cursor belongs to the journal. Move only the displayed rows across the fold.
	const pending = archive.rows.filter(item => groupOf(item) === "merge");
	const landed = unasked.filter(item => groupOf(item) === "done");
	const done =
		pending.length || landed.length
			? {
					...archive,
					rows: [...archive.rows.filter(item => groupOf(item) === "done"), ...landed],
					total: archive.total === undefined ? undefined : archive.total + landed.length - pending.length,
				}
			: archive;
	const rest = homeItemOrder(
		[...unasked.filter(item => groupOf(item) !== "done"), ...pending],
		workOf,
		() => bot.paused,
		now,
	);

	// If live `botHome` or `itemsPage` contradicts `itemsFeed` (closed items still listed open, or active live items
	// absent from the open feed), force a full authoritative seed once for that mismatch (#233).
	const lastFeedHeal = useRef<string | null>(null);
	const feedMismatchKey = useMemo(() => {
		const missing: string[] = [];
		if (home.authoritative) {
			const openIds = new Set(items.map(item => item.id));
			for (const itemId of home.liveByItem.keys()) {
				if (!openIds.has(itemId) && !closedIds.has(itemId) && !archived.ids.has(itemId)) missing.push(itemId);
			}
			for (const worker of home.workers) {
				if (
					worker.state === "working" &&
					worker.itemId &&
					!openIds.has(worker.itemId) &&
					!closedIds.has(worker.itemId) &&
					!archived.ids.has(worker.itemId)
				)
					missing.push(worker.itemId);
			}
		}
		if (staleOpenIds.length === 0 && missing.length === 0) return null;
		const uniqueMissing = [...new Set(missing)].sort();
		return JSON.stringify([bot.device ?? null, bot.id, itemRev, staleOpenIds, uniqueMissing]);
	}, [
		archived,
		bot.device,
		bot.id,
		closedIds,
		home.authoritative,
		home.liveByItem,
		home.workers,
		itemRev,
		items,
		staleOpenIds,
	]);
	useEffect(() => {
		if (!feedMismatchKey || lastFeedHeal.current === feedMismatchKey) return;
		lastFeedHeal.current = feedMismatchKey;
		syncBotFeed(bot.device ?? null, true);
	}, [bot.device, feedMismatchKey]);

	return {
		bot,
		epoch,
		online,
		home,
		needs,
		rest,
		done,
		unlinkedWorkers,
		unlinkedTitle,
		workersOf,
		workOf,
		groupOf,
		now,
		/** Whether an item reads as one at work, in two lines. */
		atWork: (item: ListedItem) => {
			const group = groupOf(item);
			return group === "working" || group === "review" || group === "merge";
		},
	};
}

export type HomeItems = ReturnType<typeof useHomeItems>;

/** One item of `list` as Home draws it; in a group's list (`group`) with its bot's face and its project. */
export function HomeItemRow({
	list,
	item,
	actions,
	group = false,
	onOpen,
}: {
	list: HomeItems;
	item: ListedItem;
	/** Open and Stop of its worker, under the pointer. */
	actions: boolean;
	group?: boolean;
	onOpen: (bot: Bot, item: ListedItem) => void;
}) {
	const { bot, home, online } = list;
	const work = list.workOf(item);
	const snoozed = isSnoozed(item, list.now);
	const queued = item.status === "working" && work === "queued" && !snoozed && !bot.paused;
	const line = home.liveByItem.get(item.id);
	const workers = list.workersOf(item);
	if (!queued && !list.atWork(item)) {
		// A pause or reminder changes the item's label, not which session Open and Stop reach.
		const phase = actions && !isClosed(item.status) ? itemWork(item, workers, line) : undefined;
		const worker =
			actions && (item.status === "working" || phase) ? rowSession(phase, workers, line).worker : undefined;
		return (
			<StaticItemRow
				bot={bot}
				group={group}
				item={item}
				onOpen={onOpen}
				online={online}
				snoozed={snoozed}
				work={boardWork(item, work)}
				worker={worker}
			/>
		);
	}
	return (
		<WorkingItemRow
			actions={actions}
			bot={bot}
			fresh={home.fresh && (home.authoritative || line?.tokensPerSecond !== undefined)}
			group={group}
			item={item}
			line={line}
			onOpen={() => onOpen(bot, item)}
			online={online}
			work={work}
			workers={workers}
		/>
	);
}
