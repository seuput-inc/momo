/**
 * The side panel's Home for a bot chat (#47, the 5.2 work surface, sheet A1; host-authoritative #140; unified #158):
 * the bot's operations, in body type and two-line rows, under four sections parted by one hairline each
 * (`PanelSection`):
 *
 * - Needs you (N): its items waiting on the owner's answer, one line each (attention mark, number, the question's first line);
 *   left out while nothing waits. A question opens its card over the chat's composer (`BotQuestionsDock`, one question
 *   at a time, its quick replies in full and Reply yourself); an item without one opens in place.
 * - Items (`할일목록` in Korean): open items by state, then by number (`homeItemOrder`, #899: running workers,
 *   other work in progress, items awaiting or under review, waiting, planned), any active unlinked worker
 *   sessions that are not tied to an item (linked workers live solely inside their item row and are never duplicated;
 *   so does a session that reviews an item's branch, #762: the row says Reviewing and what the reviewer does),
 *   followed by done items in descending number order, with all but the first three folded into a scrollable list (#76).
 *   In-progress
 *   items render in two lines (#79) from the single host-authoritative live snapshot (`useBotHome`: tool/detail, plan
 *   progress or model, elapsed clock, tokens and output rate) with integrated Open (↗) and Stop (■) actions.
 * - Routines (N): host-authoritative routines (`botHome.routines`, falling back to `useSchedulesOf` on legacy hosts),
 *   with Schedules ↗ when local.
 *   Left out while the bot has none (#164).
 * - Identity: one line, SOUL.md and MEMORY side by side, each opened in the bot's Settings (#164).
 *
 * In the phone's work sheet (`sheet`, sheet C2) Items and Routines are one 44 px line each (its name, its
 * summary, a chevron) that opens its rows in place, so Needs you stays in the first screen.
 *
 * An item opened from any of them (a row, the chat's item chip, the question inbox's Open in chat) takes the list's
 * place (`ItemInspector`, Back returns).
 */
import {
	ArrowUpRight,
	Brain,
	ChevronDown,
	ChevronRight,
	CircleAlert,
	FileText,
	ListChecks,
	ListTodo,
	Repeat,
	Square,
} from "lucide-react";
import { memo, type ReactNode, useEffect, useMemo, useRef, useState } from "react";
import { useShallow } from "zustand/react/shallow";
import { type Bot, type BotWorker, itemsNeedingYou, linkedWorkerIndex, workerKey } from "../../../shared/bots";
import { activityAt } from "../../../shared/item-activity";
import type { ItemsV2Request, ListedItem } from "../../../shared/items-v2";
import {
	type BotHomeBackgroundTask,
	type BotHomeIdentity,
	type BotHomeRoutine,
	type HomeWorker,
	type ItemLiveLine,
	useBotHome,
} from "../../hooks/use-bot-home";
import { useWorkerLinks } from "../../hooks/use-item-links";
import { cx, formatClock, formatElapsed, formatTokens } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { linkedItemTitle } from "../../lib/item-links";
import { useNowTick } from "../../lib/now-tick";
import { itemSessionRefs } from "../../lib/session-work";
import { openBotQuestion } from "../../stores/bot-questions";
import { itemCounts, itemEpoch, listedBotItems, syncBotFeed, useBotsStore } from "../../stores/bots";
import { cachedItemQuery, queryItems } from "../../stores/item-query";
import { useRuntimeTabId } from "../../stores/session-runtime-context";
import { useTabsStore } from "../../stores/tabs";
import { useUiStore } from "../../stores/ui";
import { Badge, Button, EmptyState, IconButton, LinkButton, ListRow, PanelSection, WorkingArc } from "../common";
import { oneLine } from "../layout/work-board/opened-children";
import { ChatModelLabel } from "../settings/ModelLabel";
import { modelRefOf } from "../settings/providers/provider-marks";
import { automationName, botAutomations, useSchedulesOf } from "./bot-automations";
import { homeItemOrder } from "./bot-home-order";
import { useBusy } from "./bot-kit";
import { botPageKey, openBotFile, openBotFileInPanel } from "./bot-page";
import { roundedBotRate } from "./bot-rate";
import {
	type ItemWorkers,
	itemLive,
	itemWork,
	itemWorkerIndex,
	NO_ITEM_WORKERS,
	rowSession,
	workerMark,
} from "./bot-view";
import { canOpenWorker, openBotWorker, stopBotWorker, workerDisplayTitle } from "./bot-workers";
import { ItemParticles } from "./ItemParticles";
import { ItemInspector } from "./items/ItemInspector";
import { ItemReviewBadge, ItemStatusIcon, reviewName, statusName, WorkerStatusIcon } from "./items/ItemStatusIcon";
import { isClosed, questionLine } from "./items/item-model";
import { itemPlace, panelItemsOwner, parseItemPlace } from "./items/item-place";
import { openItem, useItemsUi } from "./items/item-store";

/** Done rows the Items section shows before the fold. */
const RECENT_DONE = 3;
/** How many items at work the phone sheet's closed Items line keeps in view (#242); the rest is one "+N" line. */
const SHEET_AT_WORK = 4;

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

/**
 * One item waiting on the owner, one line (the owner's ask, 9 Dec 2026: questions fold): the attention mark, its number
 * and its question's first line. A question opens its card over the chat's composer (`BotQuestionsDock`), one at a
 * time; an item marked Needs you without a question opens in place.
 */
function NeedRow({ bot, item, onQuestion }: { bot: Bot; item: ListedItem; onQuestion?: () => void }) {
	const t = useT();
	const tabId = useBotChatTab();
	const question = item.question;
	const line = (question && questionLine(question.text)) || item.title;
	const open = () => {
		if (question && tabId) {
			openBotQuestion(tabId, item.id);
			onQuestion?.();
		} else openItem(panelItemsOwner(bot), itemPlace(bot.id, bot.device, item.id));
	};
	return (
		<li data-inspector-needs-you={item.id}>
			<ListRow
				className="min-h-8"
				buttonProps={{ "aria-description": statusName("needs_you", t) }}
				rowProps={{ "data-item-tone": "needs_you" }}
				leading={<ItemStatusIcon status="needs_you" live />}
				meta={<ChevronRight aria-hidden className="size-(--sc-icon-sm) text-(--sc-text-subtle)" />}
				onClick={open}
				size="sm"
				title={
					<>
						<span className="tabular-nums text-(--sc-text-muted)">#{item.number}</span>{" "}
						<span className="font-medium">{line}</span>
					</>
				}
				titleText={`#${item.number} ${line}`}
				tooltip={t("bots.inspector.asked", { number: item.number, title: item.title })}
			/>
		</li>
	);
}

/** The states a worker row has a word for; a record written by another version may carry none of them. */
const WORKER_STATE_WORDS: Record<string, true> = { working: true, idle: true, closed: true };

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

/**
 * A section of the phone's sheet folded to one line (C2): its mark, its name, what it holds in a word or two, and a
 * chevron; a tap opens its rows under it.
 */
function SheetFold({
	name,
	icon,
	label,
	summary,
	preview,
	children,
}: {
	name: string;
	icon: ReactNode;
	label: string;
	summary: ReactNode;
	/** What stays in view under the closed line (Items' rows at work); `more` opens the fold. */
	preview?: (more: () => void) => ReactNode;
	children: ReactNode;
}) {
	const [open, setOpen] = useState(false);
	return (
		<section
			aria-label={label}
			className="border-t border-(--sc-line) px-2 first:border-t-0"
			data-panel-section={name}
			data-sheet-fold={open ? "open" : "closed"}
		>
			<ListRow
				buttonProps={{ "aria-expanded": open }}
				className="min-h-11"
				leading={icon}
				meta={<span className="text-sc-xs text-(--sc-text-subtle) tabular-nums">{summary}</span>}
				onClick={() => setOpen(value => !value)}
				size="sm"
				title={label}
				trailing={
					open ? (
						<ChevronDown aria-hidden className="pointer-events-none size-3.5 text-(--sc-text-subtle)" />
					) : (
						<ChevronRight aria-hidden className="pointer-events-none size-3.5 text-(--sc-text-subtle)" />
					)
				}
			/>
			{open ? <div className="px-2 pb-2">{children}</div> : preview?.(() => setOpen(true))}
		</section>
	);
}

/**
 * A Home section: on a wide window a `PanelSection`, in the phone's sheet folded to one line (`SheetFold`) whose
 * `summary` says what it holds.
 */
function HomeSection({
	sheet,
	name,
	icon,
	label,
	summary,
	figure,
	end,
	headless,
	preview,
	children,
}: {
	sheet: boolean;
	/** On a wide window the panel's tab already names it. */
	headless?: boolean;
	name: string;
	icon: ReactNode;
	label: string;
	summary: ReactNode;
	figure?: number;
	end?: ReactNode;
	preview?: (more: () => void) => ReactNode;
	children: ReactNode;
}) {
	return sheet ? (
		<SheetFold icon={icon} label={label} name={name} preview={preview} summary={summary}>
			{children}
		</SheetFold>
	) : (
		<PanelSection end={end} figure={figure} headless={headless} label={label} name={name}>
			{children}
		</PanelSection>
	);
}

/** The bot's chat the panel follows for questions. */
function useBotChatTab(): string | null {
	const runtimeTab = useRuntimeTabId();
	const activeTab = useTabsStore(state => state.activeTabId);
	return runtimeTab ?? activeTab;
}

/** Stop for a worker at work on its host (local or paired peer) through `stopWorker`; `stopping` while the ask is out. */
function useWorkerStop(
	worker: BotWorker | undefined,
	bot: Bot,
	online: boolean,
): { stop: (() => void) | undefined; stopping: boolean } {
	const t = useT();
	const [stopping, run] = useBusy();
	const canStop =
		worker?.state === "working" && (online || !bot.device) && (Boolean(worker.tabId) || Boolean(worker.session));
	if (!canStop || !worker) return { stop: undefined, stopping };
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

function WorkerRow({
	bot,
	worker,
	itemTitle,
	online,
}: {
	bot: Bot;
	worker: BotWorker;
	itemTitle?: string;
	online: boolean;
}) {
	const t = useT();
	const working = worker.state === "working";
	// botHome updates live activity independently of the feed that identifies one-off tabs.
	const throwaway =
		worker.throwaway ??
		(worker.tabId && bot.workers?.some(w => w.tabId === worker.tabId && w.device === worker.device && w.throwaway));
	// Host-resolved item title first, then legacy item link, then session title (#71, #140).
	const title = workerDisplayTitle(worker, itemTitle, t("bots.chats.untitled"));
	const liveStep = working ? (callLine(worker.live) ?? phaseLabel(worker.live?.phase, t)) : null;
	const stateWord = liveStep ?? (WORKER_STATE_WORDS[worker.state] ? t(`bots.workers.state.${worker.state}`) : null);
	const model = modelRefOf(working ? (worker.live?.model ?? "") : "");
	const compactModel = model.id ? <ChatModelLabel {...model} /> : null;
	return (
		<li
			data-item-tone={workerMark(worker)}
			className="relative flex min-h-11 min-w-0 items-center gap-1 rounded-(--sc-radius-sm) px-2 py-1 hover:bg-(--sc-hover)"
			data-bot-worker={worker.state}
		>
			<span className="mr-1 flex w-(--sc-icon-md) shrink-0 justify-center text-sc-sm">
				<WorkerStatusIcon worker={worker} />
			</span>
			<span className="min-w-0 flex-1">
				<span className="flex items-center gap-2">
					<span className="truncate text-sc-sm font-medium text-(--sc-text)">{title}</span>
					{throwaway === true && (
						<Badge size="xs" variant="info">
							{t("bots.inspector.workerLookup")}
						</Badge>
					)}
				</span>
				<span className="mt-px block truncate text-sc-xs text-(--sc-text-muted)" data-bot-worker-sub>
					{stateWord}
					{stateWord && compactModel ? " · " : null}
					{compactModel ? (
						<span className="inline-flex max-w-full align-middle text-(--sc-text-subtle)">{compactModel}</span>
					) : null}
					{(stateWord || compactModel) && worker.branch ? " · " : null}
					{worker.branch ? (
						<span className="font-mono text-sc-2xs" title={worker.branch}>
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
					className="hidden shrink-0 text-right text-sc-xs text-(--sc-text-muted) tabular-nums @min-[205px]/item:inline @min-[320px]/item:min-w-[5.5ch]"
					data-inspector-item-tokens
					title={t("chat.meter.tokens", { tokens: total })}
				>
					{formatTokens(total)}
				</span>
			)}
			{rate !== undefined && (
				<span
					className="shrink-0 whitespace-nowrap text-right text-sc-xs font-medium text-(--sc-text-secondary) tabular-nums @min-[320px]/item:min-w-[8ch]"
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

const epochOf = (iso: string): number | undefined => Date.parse(iso) || undefined;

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
 * long it has run (from the host's live clock, else since the worker/item started); under the pointer that clock gives
 * its place to the worker's Open and Stop. Under: what the worker does now in one line (from the host's live snapshot)
 * and its plan's progress or its model. A worker ready for review shows the merge mark and a badge with no clock.
 * While another session reviews that branch (#762) the row is that session's: a Reviewing badge by the title, then its
 * own call, model, clock, tokens, Open and Stop; when it ends the row is ready to merge again. The row always speaks for
 * one session (`rowSession`), however many work on the item: what it says is what its Stop ends.
 * While one is at work the row's background carries `ItemParticles`, a field
 * that moves by the row's tok/s and fills by its token total; a row ready to merge has none.
 */
function WorkingItemRow({
	bot,
	item,
	workers,
	line,
	fresh,
	online,
	actions,
	onOpen,
}: {
	bot: Bot;
	item: ListedItem;
	workers: ItemWorkers<HomeWorker>;
	line: ItemLiveLine | undefined;
	fresh: boolean;
	online: boolean;
	actions: boolean;
	onOpen: () => void;
}) {
	const t = useT();
	const work = itemWork(item, workers, Boolean(line));
	const review = work === "review";
	const reviewing = work === "reviewing";
	const { worker, live, alone } = rowSession(work, workers, line);
	const model = modelRefOf(live.model ?? "");
	const compactModel = model.id ? <ChatModelLabel {...model} /> : null;
	const name = `#${item.number} ${item.title}`;
	const atWork = worker?.state === "working";
	const sample = !review && fresh ? live.tokensPerSecond : undefined;
	const rate = roundedBotRate(sample);
	const since = review
		? undefined
		: (live.since ?? (atWork ? epochOf(worker.since) : undefined) ?? epochOf(item.updatedAt));
	const status = review || reviewing ? work : "working";
	const label = review
		? reviewName(!!worker?.branch, t)
		: reviewing
			? t("bots.inspector.itemReviewing")
			: statusName("working", t);
	const activity = review
		? label
		: (callLine(live) ??
			phaseLabel(live.phase, t) ??
			(worker && !atWork && !line ? t("bots.workers.state.idle") : t("bots.inspector.itemWorking")));
	const side = review ? null : (live.progress ?? compactModel);
	const canStop =
		worker?.state === "working" && (online || !bot.device) && (Boolean(worker.tabId) || Boolean(worker.session));
	const quick = actions && worker !== undefined && (canOpenWorker(worker, bot) || canStop);
	// The item's total is all the work on it, so it is the row's only while one worker has it to itself: a reviewer, or
	// a worker beside one, counts its own, and none until the host read one.
	const total = reviewing
		? worker?.live?.usageTotal
		: alone || review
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
			{!review && <ItemParticles seed={item.id} tokens={total} tokensPerSecond={sample} />}
			<ItemStatusIcon live={review || atWork || line !== undefined || itemLive(item)} status={status} />
			<span className="flex min-w-0 items-center gap-x-2 gap-y-0.5 @max-[230px]/item:flex-wrap">
				{/* The row's one click target: its `after` covers both lines; the controls sit above it. */}
				<LinkButton
					aria-description={label}
					className="min-w-min flex-1 text-sc-sm font-medium text-(--sc-text)! no-underline! after:absolute after:inset-0 after:rounded-(--sc-radius-sm)"
					data-row-hit=""
					onClick={onOpen}
					title={name}
					tone="inherit"
				>
					<ItemName item={item} />
				</LinkButton>
				{reviewing && (
					// Beside the title, as in the Items list: the line under it stays whole for what the reviewer does. The
					// narrowest panel has no room for both, so there it takes a line of its own.
					<span className="flex shrink-0 @max-[230px]/item:order-last @max-[230px]/item:basis-full">
						<ItemReviewBadge label={label} />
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
			<span className="col-start-2 mt-0.5 flex min-w-0 items-center gap-1.5 text-sc-xs text-(--sc-text-muted) @min-[350px]/item:gap-2">
				<span
					className="min-w-0 flex-1 truncate"
					data-inspector-item-activity
					title={review ? undefined : activity}
				>
					{review ? <ItemReviewBadge label={activity} /> : activity}
				</span>
				{side && (
					// What it does now is the line; a long model name gives way first.
					<span
						className={cx(
							"truncate text-right text-(--sc-text-secondary) tabular-nums",
							rate ? "max-w-1/4 @min-[350px]/item:max-w-2/5" : "max-w-2/5 flex-none",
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

function BackgroundElapsed({ since }: { since: number }) {
	const now = useNowTick(true);
	return <span data-inspector-background-elapsed>{formatElapsed(Math.max(0, now - since))}</span>;
}

/**
 * Live background tasks (async terminals, background tasks, running/watching schedules) from `botHome` (#159).
 * Hidden completely when nothing is running in the background.
 */
function BackgroundTasks({ tasks }: { tasks: readonly BotHomeBackgroundTask[] }) {
	const t = useT();
	if (tasks.length === 0) return null;
	return (
		<PanelSection figure={tasks.length} label={t("bots.inspector.background")} name="background">
			<ul className="-mx-2 flex flex-col" data-inspector-background>
				{tasks.map(task => (
					<li
						className="flex min-h-7 min-w-0 items-center gap-2 rounded-(--sc-radius-sm) px-2 py-1"
						data-inspector-background-kind={task.kind}
						data-inspector-background-task={task.id}
						key={task.id}
					>
						<span className="flex w-3.5 shrink-0 items-center justify-center text-sc-sm">
							<WorkingArc state="background" />
						</span>
						<span className="min-w-0 flex-1 truncate text-sc-sm text-(--sc-text)" title={task.title}>
							{task.title}
						</span>
						{task.startedAtMs !== undefined && (
							<span className="shrink-0 text-sc-xs text-(--sc-text-subtle) tabular-nums">
								<BackgroundElapsed since={task.startedAtMs} />
							</span>
						)}
					</li>
				))}
			</ul>
		</PanelSection>
	);
}
function Routines({ bot, routines, sheet }: { bot: Bot; routines: readonly BotHomeRoutine[] | null; sheet: boolean }) {
	const t = useT();
	// Fall back to `useSchedulesOf` only when host-authoritative `botHome.routines` is not yet available (legacy hosts).
	const schedules = useSchedulesOf(bot.device, routines === null);
	const rows: readonly BotHomeRoutine[] = useMemo(() => {
		if (routines !== null) return routines;
		return botAutomations(bot, schedules).map(row => ({
			id: row.schedule.id,
			name: row.schedule.name,
			state: row.state,
			next: row.next,
		}));
	}, [bot, routines, schedules]);
	const label = (row: BotHomeRoutine) => automationName(row.name, bot.name);
	// Settings › Schedules is this computer's: a paired host's bot's routines are listed here only.
	const openSchedules = bot.device ? undefined : () => useUiStore.getState().openSettings("schedules");
	const list = rows.length > 0 && (
		<ul className="-mx-2 flex flex-col" data-bot-automations>
			{rows.map(row => (
				<li key={row.id}>
					<ListRow
						leading={
							row.state === "failed" ? (
								<CircleAlert aria-hidden className="text-(--sc-danger)" />
							) : row.state === "running" ? (
								<WorkingArc state="background" />
							) : (
								<Repeat aria-hidden />
							)
						}
						meta={
							<span className="text-sc-xs text-(--sc-text-subtle) tabular-nums">
								{row.state === "scheduled" && row.next
									? formatClock(row.next)
									: t(`bots.automations.state.${row.state}`)}
							</span>
						}
						onClick={openSchedules}
						rowProps={{ "data-bot-automation": row.state }}
						size="sm"
						title={label(row)}
					/>
				</li>
			))}
		</ul>
	);
	// Like Workers, the section is left out while the bot has no routines (#164).
	if (!list) return null;
	const next = rows.find(row => row.state === "scheduled" && row.next)?.next;
	return (
		<HomeSection
			end={
				openSchedules && (
					<LinkButton onClick={openSchedules} tone="muted">
						{t("bots.inspector.schedules")}
						<ArrowUpRight aria-hidden className="ms-0.5 inline size-3 align-[-0.125em]" />
					</LinkButton>
				)
			}
			figure={rows.length}
			icon={<Repeat aria-hidden />}
			label={t("bots.inspector.routines")}
			name="routines"
			sheet={sheet}
			summary={next ? formatClock(next) : rows.length}
		>
			{list}
		</HomeSection>
	);
}

/**
 * Identity in one line (#164): the section's name, then SOUL.md and MEMORY side by side, each opening its file in the
 * bot's Settings (the panel's own Settings tab; from the phone's sheet, the bot's page). The same line on a wide window
 * and in the phone's sheet: there is nothing more to fold away.
 */
function Identity({ bot, identity, sheet }: { bot: Bot; identity: BotHomeIdentity | null; sheet: boolean }) {
	const t = useT();
	const specialty = identity?.specialty ?? bot.specialty ?? undefined;
	const files = [
		{ file: "soul" as const, name: "SOUL.md", tooltip: specialty ?? t("bots.inspector.soul"), icon: <FileText /> },
		{ file: "memory" as const, name: "MEMORY", tooltip: t("bots.inspector.memory"), icon: <Brain /> },
	];
	return (
		<PanelSection
			className="pb-2"
			end={
				<span className="-me-2 flex items-center gap-0.5">
					{files.map(entry => (
						<span className="flex" data-bot-identity={entry.file} key={entry.file}>
							<Button
								icon={entry.icon}
								// The panel has the bot's Settings beside its chat; the phone's sheet has no tabs, so it opens the page.
								onClick={() =>
									sheet ? openBotFile(bot.id, entry.file, bot.device) : openBotFileInPanel(entry.file)
								}
								size="sm"
								title={entry.tooltip}
								variant="ghost"
							>
								<span className="font-mono">{entry.name}</span>
							</Button>
						</span>
					))}
				</span>
			}
			label={t("bots.inspector.identity")}
			name="identity"
		>
			{null}
		</PanelSection>
	);
}

// A live rate update for one worker must not render the rest of the list again.
const StaticItemRow = memo(function StaticItemRow({ bot, item }: { bot: Bot; item: ListedItem }) {
	const t = useT();
	const closed = item.status === "done";
	return (
		<li className="@container/item">
			<ListRow
				className="min-h-8"
				buttonProps={{ "aria-description": statusName(item.status, t) }}
				leading={<ItemStatusIcon live status={item.status} />}
				// A done row's mark says it: it carries no status word, and its title steps back.
				meta={
					!closed || item.usageTotal ? (
						<span className="flex items-center gap-2 text-sc-xs text-(--sc-text-muted)">
							{!closed && t(`bots.items.status.${item.status}`)}
							<ItemTokens total={item.usageTotal} />
						</span>
					) : undefined
				}
				onClick={() => openItem(panelItemsOwner(bot), itemPlace(bot.id, bot.device, item.id))}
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

export function BotInspectorHome({
	bot,
	sheet = false,
	sheetHead,
	sheetWork,
	onQuestion,
}: {
	bot: Bot;
	sheet?: boolean;
	/** After a Needs you row opened its question over the composer (the phone's sheet steps aside). */
	onQuestion?: () => void;
	/** The phone sheet's first line over the sections (the usage meters); an opened item's page draws none. */
	sheetHead?: ReactNode;
	/** The phone sheet's own rows of the chat's work (the board's zones), under Workers and over the folded lines. */
	sheetWork?: ReactNode;
}) {
	const t = useT();
	const owner = panelItemsOwner(bot);
	const opened = useItemsUi(s => s.open[owner] ?? null);
	const epoch = useBotsStore(() => itemEpoch(bot.device ?? null));
	// ItemFeed replaces individual slots in place. Snapshot this bot so changes to other bots skip Home.
	const items = useBotsStore(useShallow(s => listedBotItems(s.state, bot.device, bot.id).slice()));
	const counts = useBotsStore(() => itemCounts(bot.device, bot.id));
	const itemRev = useBotsStore(s => s.itemRevision(bot.device, bot.id));
	const online = useBotsStore(s => s.hostLive(bot.device));
	const [earlier, setEarlier] = useState(false);
	const done = useDoneItems(
		bot,
		online,
		items,
		counts?.closedTotal ? JSON.stringify([bot.device, bot.id, epoch, counts.archiveRevision]) : null,
		earlier,
	);
	const closedIds = done.closedIds;
	const staleOpenIds = useMemo(
		() =>
			items.filter(item => !item.closedAt && !isClosed(item.status) && closedIds.has(item.id)).map(item => item.id),
		[closedIds, items],
	);
	const open = items.filter(item => !item.closedAt && !isClosed(item.status) && !closedIds.has(item.id));
	const needs = itemsNeedingYou(open, null, Date.now());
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
	const refreshKey = `${epoch ?? ""}:${itemRev}:${(bot.workers ?? []).map(w => `${w.session}:${w.state}`).join(",")}`;
	const home = useBotHome(bot, { online, active: !opened, hasRunningWork, refreshKey });
	// One state reads together (#323): what waits for its merge, what a worker is at, then the rest by status.
	const links = useMemo(() => itemLinks(items, done.rows), [items, done.rows]);
	const { linked, unlinked } = useMemo(() => homeWorkers(links, home.workers), [links, home.workers]);
	// A worker may belong to a done item behind the fold. Resolve those sessions together
	// from the host's link index, without fetching more pages or individual item histories.
	const partial = done.total !== undefined && done.total > done.rows.length;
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
	const workOf = (item: ListedItem) => itemWork(item, workersOf(item), home.liveByItem.has(item.id));
	const rest = homeItemOrder(unasked, workOf);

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

	// Show the three highest done numbers before the fold (#76, #899).
	const doneRows = useMemo(() => homeItemOrder(done.rows), [done.rows]);
	const recentDone = useMemo(() => doneRows.slice(0, RECENT_DONE), [doneRows]);
	const earlierCount = (done.total ?? doneRows.length) - RECENT_DONE;
	const earlierDone = useMemo(() => doneRows.slice(RECENT_DONE), [doneRows]);
	const [openedBot, openedId] = opened ? parseItemPlace(botPageKey(bot.id, bot.device), opened) : ["", null];
	if (openedId != null && openedBot === botPageKey(bot.id, bot.device)) {
		const order = [...needs, ...rest, ...recentDone, ...(earlier ? earlierDone : [])].map(item =>
			itemPlace(bot.id, bot.device, item.id),
		);
		return (
			<div
				className="flex min-h-0 min-w-0 flex-1 flex-col"
				data-inspector-bot={bot.id}
				data-inspector-item={openedId}
			>
				<ItemInspector
					key={`${epoch}:${opened}`}
					bot={bot}
					id={openedId}
					order={order}
					onBack={() => openItem(owner, null)}
					onStep={place => openItem(owner, place)}
				/>
			</div>
		);
	}
	const workingRow = (item: ListedItem) =>
		item.status === "working" || (!isClosed(item.status) && workOf(item) !== undefined);
	const itemRow = (item: ListedItem) => {
		if (!workingRow(item)) return <StaticItemRow key={item.id} bot={bot} item={item} />;
		const line = home.liveByItem.get(item.id);
		return (
			<WorkingItemRow
				actions={!sheet}
				bot={bot}
				fresh={home.fresh && (home.authoritative || line?.tokensPerSecond !== undefined)}
				item={item}
				key={item.id}
				line={line}
				onOpen={() => openItem(owner, itemPlace(bot.id, bot.device, item.id))}
				online={online}
				workers={workersOf(item)}
			/>
		);
	};
	const hasRows = rest.length > 0 || unlinkedWorkers.length > 0 || recentDone.length > 0;
	// Open items and active unlinked workers sit above the done rows.
	const itemRows = hasRows ? (
		<>
			{(rest.length > 0 || unlinkedWorkers.length > 0) && (
				<ul className="-mx-2 flex flex-col gap-0.5" data-inspector-items>
					{rest.map(itemRow)}
					{unlinkedWorkers.map(worker => (
						<WorkerRow
							bot={bot}
							itemTitle={unlinkedTitle(worker)}
							key={workerKey(worker)}
							online={online}
							worker={worker}
						/>
					))}
				</ul>
			)}
			{recentDone.length > 0 && (
				<ul
					className="-mx-2 mt-1 flex flex-col border-t border-(--sc-line) pt-1 first:mt-0 first:border-t-0 first:pt-0"
					data-inspector-done-items
				>
					{recentDone.map(itemRow)}
				</ul>
			)}
			{earlierCount > 0 && (
				<>
					<Button
						aria-expanded={earlier}
						className="-ml-2"
						data-inspector-done-more=""
						icon={earlier ? <ChevronDown /> : <ChevronRight />}
						onClick={() => setEarlier(value => !value)}
						size="sm"
						variant="ghost"
					>
						{t(earlier ? "bots.inspector.doneLess" : "bots.inspector.doneMore", { count: earlierCount })}
					</Button>
					{earlier && (
						// However many there are, they scroll in here: the sections under them keep their place.
						<ul
							className="-mx-2 mt-1 flex max-h-64 flex-col overflow-y-auto overscroll-contain"
							data-inspector-done-earlier
						>
							{earlierDone.map(itemRow)}
						</ul>
					)}
				</>
			)}
		</>
	) : null;
	const doneCount = done.total ?? "—";
	// The phone sheet keeps what is at work in view under its closed Items line (#242), in Home's order; with nothing
	// at work the line stands alone.
	const atWork = sheet ? rest.filter(item => item.status === "needs_you" || workingRow(item)) : [];
	const workersAtWork = sheet ? unlinkedWorkers.filter(worker => worker.state === "working") : [];
	const shownItems = atWork.slice(0, SHEET_AT_WORK);
	const shownWorkers = workersAtWork.slice(0, SHEET_AT_WORK - shownItems.length);
	const moreOpen = rest.length + unlinkedWorkers.length - shownItems.length - shownWorkers.length;
	const atWorkPreview =
		shownItems.length + shownWorkers.length > 0
			? (more: () => void) => (
					<div className="px-2 pb-2">
						<ul className="-mx-2 flex flex-col gap-0.5" data-inspector-at-work>
							{shownItems.map(itemRow)}
							{shownWorkers.map(worker => (
								<WorkerRow
									bot={bot}
									itemTitle={unlinkedTitle(worker)}
									key={workerKey(worker)}
									online={online}
									worker={worker}
								/>
							))}
						</ul>
						{moreOpen > 0 && (
							<Button
								className="-ml-2"
								data-inspector-at-work-more=""
								icon={<ChevronRight />}
								onClick={more}
								size="sm"
								variant="ghost"
							>
								{t("bots.inspector.itemsMore", { count: moreOpen })}
							</Button>
						)}
					</div>
				)
			: undefined;
	return (
		<div
			className="flex min-w-0 flex-col overflow-auto pb-3"
			data-inspector-bot={bot.id}
			data-inspector-sheet={sheet || undefined}
		>
			{sheetHead}
			{needs.length > 0 && (
				<PanelSection figure={needs.length} label={t("bots.needs.title")} name="needs">
					<ul className="-mx-2 flex flex-col gap-0.5" data-inspector-needs>
						{needs.map(item => (
							<NeedRow bot={bot} item={item} key={item.id} onQuestion={onQuestion} />
						))}
					</ul>
				</PanelSection>
			)}
			{sheetWork}
			<HomeSection
				headless
				icon={<ListTodo aria-hidden />}
				label={t("bots.pane.items")}
				name="items"
				preview={atWorkPreview}
				sheet={sheet && hasRows}
				summary={
					<span data-inspector-done>
						{rest.length + unlinkedWorkers.length} · {t("bots.inspector.itemsDone")} {doneCount}
					</span>
				}
			>
				{itemRows ??
					(needs.length === 0 && (
						<EmptyState
							description={t("panel.inspector.emptyItems", { name: bot.name })}
							icon={<ListChecks />}
							size="row"
							title={t("bots.items.empty.title")}
						/>
					))}
			</HomeSection>
			<BackgroundTasks tasks={home.backgroundTasks} />
			<Routines bot={bot} routines={home.routines} sheet={sheet} />
			<Identity bot={bot} identity={home.identity} sheet={sheet} />
		</div>
	);
}
