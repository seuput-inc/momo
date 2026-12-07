/**
 * The side panel's Home for a bot chat (#47, the 5.2 work surface, sheet A1): the bot's operations, in body type and
 * two-line rows, under five sections parted by one hairline each (`PanelSection`), with one white button on the
 * screen at most (the first quick reply of the first question):
 *
 * - Needs you (N): its items waiting on the owner's answer, the question in full, the item under it, its quick replies
 *   and Reply yourself (the item opened in place, Orca's `BotItemPane`); left out while nothing waits. The question's
 *   line opens the item too. An answer goes through the core's `items` command (`sendComment`).
 * - Workers (N): the sessions its chats opened or were handed (`bot.workers`), the title over what each does; a running
 *   one has Open and Stop, a finished one with a branch Merge (the ask goes into the bot's own message box: the bot
 *   lands it with `momo_merge`) and Open.
 * - Items (N · done M): its other open items, in progress first and then the waiting ones, every one of them; under
 *   them its three latest done items, and one line that opens the earlier ones in a list that scrolls in itself (#76).
 *   A row opens the item in place. One in progress has two lines (#79, `WorkingItemRow`): its running clock, with its
 *   worker's Open and Stop in the clock's place under the pointer, over what the worker does now and its plan's
 *   progress or its model; once that worker has finished with a branch, the done mark, "Ready to
 *   merge" and Merge. What the worker does now and runs on come from the bot's host (`useItemsLive`, #109), here and
 *   on a paired computer's Home alike.
 * - Routines (N): its schedules and watches with their next run, and Schedules ↗ (Settings › Schedules).
 * - Identity: SOUL.md and MEMORY.md, opened in the bot's Settings.
 *
 * In the phone's work sheet (`sheet`, sheet C2) Items, Routines and Identity are one 44 px line each (its name, its
 * summary, a chevron) that opens its rows in place, so Needs you and Workers stay in the first screen.
 *
 * An item opened from any of them (a row, the chat's item chip, the question inbox's Open in chat) takes the list's
 * place (`ItemInspector`, Back returns). The rows come from the core's items read, the one source every view reads.
 */
import {
	ArrowUpRight,
	Brain,
	Check,
	ChevronDown,
	ChevronRight,
	CircleAlert,
	Clock,
	FileText,
	GitMerge,
	ListChecks,
	ListTodo,
	Repeat,
	Reply,
	Square,
} from "lucide-react";
import { type ReactNode, useCallback, useEffect, useMemo, useState, useSyncExternalStore } from "react";
import type { StoreApi } from "zustand/vanilla";
import { type Bot, type BotWorker, itemsNeedingYou } from "../../../shared/bots";
import { activityAt } from "../../../shared/item-activity";
import type { ItemsV2Request, ListedItem } from "../../../shared/items-v2";
import { useWorkerItemTitles } from "../../hooks/use-item-links";
import { type ItemLiveLine, useItemsLive } from "../../hooks/use-items-live";
import { handToTab } from "../../lib/composer-handoff";
import { cx, formatClock, formatElapsed } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { abortActiveTurn } from "../../lib/messages";
import { useNowTick } from "../../lib/now-tick";
import { createTabRpc } from "../../lib/tab-rpc";
import { ensureAgentReviewSubscription, useAgentReviewStore } from "../../stores/agent-review";
import { itemCounts, itemEpoch, listedBotItems, useBotsStore } from "../../stores/bots";
import { cachedItemQuery, queryItems } from "../../stores/item-query";
import type { ModelStore } from "../../stores/model";
import { type RuntimeStoreKey, useRuntimeTabId, useTabSessionRuntime } from "../../stores/session-runtime-context";
import { ensureTabRuntime } from "../../stores/tab-runtime";
import { useTabsStore } from "../../stores/tabs";
import { toastError } from "../../stores/toast";
import type { TodoStore } from "../../stores/todo";
import { useUiStore } from "../../stores/ui";
import { Button, EmptyState, IconButton, LinkButton, ListRow, PanelSection, StatusDot, WorkingArc } from "../common";
import { oneLine } from "../layout/work-board/opened-children";
import { useModelLabel } from "../settings/ModelLabel";
import { compactModelText, modelRefOf } from "../settings/providers/provider-marks";
import { automationName, botAutomations, useSchedulesOf } from "./bot-automations";
import { botPageKey, openBotFile } from "./bot-page";
import { ItemInspector } from "./items/ItemInspector";
import { ItemStatusIcon, itemLive } from "./items/ItemStatusIcon";
import { isClosed, questionLine } from "./items/item-model";
import { itemPlace, panelItemsOwner, parseItemPlace } from "./items/item-place";
import { openItem, sendComment, useItemsUi } from "./items/item-store";

/** Done rows the Items section shows before the fold. */
const RECENT_DONE = 3;

/** In progress first, then the rest of the open items (planned, waiting) in the order the feed gives them. */
function workingFirst(items: readonly ListedItem[]): ListedItem[] {
	const rank = (item: ListedItem) => (item.status === "working" ? 0 : 1);
	return [...items].sort((a, b) => rank(a) - rank(b));
}

/**
 * The bot's done items, most recent first, and whether every one is read. The open feed holds no closed row and its
 * `closedTotal` groups done and canceled, so the rows come from the versioned archive, page by page (the newest page
 * shows at once); a list without an archive (`listed`) is sorted here the way the archive orders its own.
 */
function useDoneItems(
	bot: Bot,
	online: boolean,
	listed: readonly ListedItem[],
	source: string | null,
): { rows: readonly ListedItem[]; complete: boolean } {
	const [read, setRead] = useState<{ source: string; rows: ListedItem[]; complete: boolean }>();
	const { id, device } = bot;
	useEffect(() => {
		if (source === null) return;
		let active = true;
		const rows: ListedItem[] = [];
		async function walk(source: string) {
			let request: Extract<ItemsV2Request, { action: "itemsPage" }> = { protocol: 2, action: "itemsPage", id };
			while (active) {
				const page =
					cachedItemQuery(device ?? null, request) ?? (online && (await queryItems(device ?? null, request)));
				if (!page || !active) return;
				const before = request.before;
				if (
					page.next &&
					before &&
					(page.next.at > before.at || (page.next.at === before.at && page.next.number >= before.number))
				)
					return;
				for (const row of page.closed) if (row.status === "done") rows.push(device ? { ...row, device } : row);
				setRead({ source, rows: [...rows], complete: !page.next });
				if (!page.next) return;
				request = { ...request, before: page.next };
			}
		}
		void walk(source).catch(() => {});
		return () => {
			active = false;
		};
	}, [device, id, online, source]);
	return useMemo(() => {
		if (source !== null)
			return read?.source === source ? { rows: read.rows, complete: read.complete } : { rows: [], complete: false };
		const now = Date.now();
		const rows = listed
			.filter(item => item.status === "done")
			.map(item => ({ item, at: activityAt(item, now) }))
			.sort((a, b) => b.at - a.at || b.item.number - a.item.number)
			.map(entry => entry.item);
		return { rows, complete: true };
	}, [listed, read, source]);
}

/** One question waiting on the owner: the question, its item, its quick replies (`primary`: the screen's one white). */
function NeedRow({ bot, item, primary }: { bot: Bot; item: ListedItem; primary: boolean }) {
	const t = useT();
	const owner = panelItemsOwner(bot);
	const openHere = () => openItem(owner, itemPlace(bot.id, bot.device, item.id));
	const question = item.question;
	const options = question?.options ?? [];
	return (
		<li className="border-l border-(--sc-attention) py-px pl-3" data-inspector-needs-you={item.id}>
			<LinkButton
				className="block w-full text-left text-sc-md leading-normal font-medium text-(--sc-text)"
				onClick={openHere}
				tone="inherit"
			>
				{question ? questionLine(question.text) : item.title}
			</LinkButton>
			<p className="mt-1 flex min-w-0 items-center gap-1.5 text-sc-xs text-(--sc-text-muted)">
				<StatusDot decorative tone="attention" />
				<span className="truncate">{t("bots.inspector.asked", { number: item.number, title: item.title })}</span>
			</p>
			{question && (
				<div className="mt-2.5 flex flex-wrap items-center gap-1.5" data-inspector-quick-replies>
					{options.map((option, index) => (
						<Button
							className="max-w-full min-w-0"
							data-choice={option}
							key={option}
							onClick={() => sendComment(item, option, question.id)}
							size="sm"
							variant={primary && index === 0 ? "primary" : "secondary"}
						>
							<span className="truncate">{option}</span>
						</Button>
					))}
					<Button
						className="-mr-1.5 ml-auto text-(--sc-text-muted)"
						data-inspector-reply=""
						icon={<Reply />}
						onClick={openHere}
						size="sm"
						variant="ghost"
					>
						{t("bots.inspector.reply")}
					</Button>
				</div>
			)}
		</li>
	);
}

/** Open a worker's session: its tab while one holds it, else its saved file. */
function openWorker(worker: BotWorker): void {
	useUiStore.getState().closeDestination();
	const tabs = useTabsStore.getState();
	if (worker.tabId) void tabs.switchTab(worker.tabId).catch(() => {});
	else void tabs.openTab({ cwd: worker.cwd, sessionPath: worker.session, kind: "agent" }).catch(() => {});
}

const workerOpens = (worker: BotWorker) =>
	Boolean(worker.tabId) || worker.session.includes("/") || worker.session.includes("\\");

/** The states a worker row has a word for; a record written by another version may carry none of them. */
const WORKER_STATE_WORDS: Record<string, true> = { working: true, idle: true, closed: true };

/** A worktree branch's own name ("momo/agent/agent-72210c11" → "agent-72210c11"); the whole branch is the tooltip. */
const branchLeaf = (branch: string) => branch.slice(branch.lastIndexOf("/") + 1) || branch;

/** Stop as the composer draws it: a small filled square, lighter than an outlined icon in a dense row. */
function StopGlyph() {
	return (
		<span className="flex">
			<Square aria-hidden className="size-2.5 fill-current" />
		</span>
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
	children,
}: {
	name: string;
	icon: ReactNode;
	label: string;
	summary: ReactNode;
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
			{open && <div className="px-2 pb-2">{children}</div>}
		</section>
	);
}

/** The bot's chat the panel follows: a worker's merge is asked in its message box. */
function useBotChatTab(): string | null {
	const runtimeTab = useRuntimeTabId();
	const activeTab = useTabsStore(state => state.activeTabId);
	return runtimeTab ?? activeTab;
}

/** Stop for a worker at work on a tab here (`abortActiveTurn`); `stopping` while the ask is out. */
function useWorkerStop(worker: BotWorker | undefined): { stop: (() => void) | undefined; stopping: boolean } {
	const t = useT();
	const [stopping, setStopping] = useState(false);
	const tabId = worker?.state === "working" ? worker.tabId : undefined;
	if (!tabId) return { stop: undefined, stopping };
	const stop = async () => {
		setStopping(true);
		try {
			await abortActiveTurn(createTabRpc(ensureTabRuntime(tabId).command), tabId, "agents-page");
		} catch (cause) {
			toastError({ title: t("bots.inspector.workerStopFailed"), error: cause });
		} finally {
			setStopping(false);
		}
	};
	return { stop: () => void stop(), stopping };
}

/**
 * Merge for a finished worker with a branch: the ask goes into the bot chat's message box, so the bot lands it with
 * `momo_merge`. `title` is what the worker is shown by.
 */
function useWorkerMerge(worker: BotWorker | undefined, title: string): (() => void) | undefined {
	const t = useT();
	const chatTab = useBotChatTab();
	const branch = worker?.state === "idle" ? worker.branch : null;
	if (!branch || !chatTab) return undefined;
	return () => handToTab(chatTab, { text: t("bots.inspector.workerMergeAsk", { title, branch }), mode: "append" });
}

function WorkerRow({ worker, itemTitle }: { worker: BotWorker; itemTitle?: string }) {
	const t = useT();
	const working = worker.state === "working";
	const finished = worker.state === "idle";
	// The item it works on names it; a worker no item names keeps its session's title (#71).
	const title = itemTitle || worker.title || t("bots.chats.untitled");
	const stateWord = WORKER_STATE_WORDS[worker.state] ? t(`bots.workers.state.${worker.state}`) : null;
	const { stop, stopping } = useWorkerStop(worker);
	const merge = useWorkerMerge(worker, title);
	return (
		<li className="flex min-h-11 min-w-0 items-center gap-1" data-bot-worker={worker.state}>
			<span className="mr-1.5 flex w-3.5 shrink-0 justify-center text-sc-sm">
				{working ? (
					<WorkingArc state="turn" />
				) : finished ? (
					<Check aria-hidden className="size-3.5 text-(--sc-success)" />
				) : (
					<StatusDot decorative tone="neutral" />
				)}
			</span>
			<span className="min-w-0 flex-1">
				<span className="block truncate text-sc-sm font-medium text-(--sc-text)">{title}</span>
				<span className="mt-px block truncate text-sc-xs text-(--sc-text-muted)" data-bot-worker-sub>
					{stateWord}
					{stateWord && worker.branch ? " · " : null}
					{worker.branch ? (
						<span className="font-mono text-sc-2xs" title={worker.branch}>
							{branchLeaf(worker.branch)}
						</span>
					) : null}
				</span>
			</span>
			{merge && (
				<Button className="mr-0.5" icon={<GitMerge />} onClick={merge} size="sm" variant="secondary">
					{t("bots.inspector.workerMerge")}
				</Button>
			)}
			{workerOpens(worker) && (
				<IconButton
					className="text-(--sc-text-subtle)"
					icon={<ArrowUpRight />}
					label={t("bots.inspector.workerOpen")}
					onClick={() => openWorker(worker)}
					size="sm"
				/>
			)}
			{stop && (
				<IconButton
					className="text-(--sc-text-subtle)"
					icon={<StopGlyph />}
					label={t("bots.inspector.workerStop")}
					loading={stopping}
					onClick={stop}
					size="sm"
				/>
			)}
		</li>
	);
}

/** The worker a bot item's session link names: the one at work, else the newest one still open. */
function itemWorker(item: ListedItem, bot: Bot): BotWorker | undefined {
	const refs =
		"events" in item ? item.links.filter(link => link.kind === "session").map(link => link.ref) : item.sessionLinks;
	if (refs.length === 0) return undefined;
	// The core first records a worker's tab id, then replaces it with its session path. A tab id never crosses hosts.
	const linked = (bot.workers ?? []).filter(
		worker =>
			worker.state !== "closed" &&
			(refs.includes(worker.session) || (!bot.device && worker.tabId !== undefined && refs.includes(worker.tabId))),
	);
	return linked.findLast(worker => worker.state === "working") ?? linked.at(-1);
}

/**
 * One word of another tab's runtime store (its plan's progress, its model), following that store as it changes; null
 * while this window holds no runtime of the tab.
 */
function useTabStoreWord<S>(
	tabId: string | undefined,
	key: RuntimeStoreKey,
	word: (state: S) => string | null,
): string | null {
	const store = useTabSessionRuntime(tabId ?? null)?.stores.get(key) as StoreApi<S> | undefined;
	const subscribe = useCallback((listener: () => void) => store?.subscribe(listener) ?? (() => {}), [store]);
	const read = () => (store ? word(store.getState()) : null);
	return useSyncExternalStore(subscribe, read, read);
}

/** A plan's progress, "3/5": its closed tasks over the ones it still counts; null without a plan. */
function todoProgress({ phases }: TodoStore): string | null {
	const tasks = phases.flatMap(phase => phase.tasks).filter(task => task.status !== "abandoned");
	return tasks.length > 0 ? `${tasks.filter(task => task.status === "completed").length}/${tasks.length}` : null;
}

const modelSelector = ({ model }: ModelStore) => (model ? `${model.provider}/${model.id}` : null);

/** What a call works on, after its tool: "Bash · cargo test". */
const callLine = ({ tool, detail }: ItemLiveLine) => (tool ? oneLine(detail ? `${tool} · ${detail}` : tool) : null);

/**
 * What a worker's session says of itself right now: its host's live line for the item (`line`: its tool call, its
 * model, its turn's start; the one source for a paired host's bot, which carries no workers here), and what this
 * window already holds: its tab (the turn's start), main's review list of whichever chat opened it (its open tool
 * call, its last report, its model) and its own runtime (its plan, its model).
 */
function useWorkerLive(worker: BotWorker | undefined, line: ItemLiveLine | undefined) {
	const session = worker?.session;
	const tabId = worker?.tabId;
	const since = useTabsStore(state => (tabId ? state.tabs.find(tab => tab.id === tabId)?.runningSince : undefined));
	const review = useAgentReviewStore(state => {
		if (!session) return undefined;
		for (const items of Object.values(state.byTab))
			for (const item of items)
				if (item.sessionPath === session || item.tabId === session || (tabId && item.tabId === tabId)) return item;
		return undefined;
	});
	const usedModel = useAgentReviewStore(state =>
		session ? (state.usage[session] ?? (tabId ? state.usage[tabId] : undefined))?.model : undefined,
	);
	const ownModel = useTabStoreWord(tabId, "model", modelSelector);
	const progress = useTabStoreWord(tabId, "todo", todoProgress);
	const model = modelRefOf(line?.model ?? usedModel ?? ownModel ?? "");
	const label = useModelLabel(model.provider, model.id);
	return {
		since: since ?? review?.runningSince ?? line?.since,
		stopping: review?.stopping === true,
		call: line ? callLine(line) : null,
		step: review?.step?.trim() ? oneLine(review.step) : null,
		report: review?.report?.text.trim() ? oneLine(review.report.text) : null,
		progress,
		model: model.id ? compactModelText(label) : null,
	};
}

/** A running clock from `since` ("3m 14s"), on the one tick every live clock shares. */
function Elapsed({ since }: { since: number }) {
	const now = useNowTick(true);
	return <span data-inspector-item-elapsed>{formatElapsed(Math.max(0, now - since))}</span>;
}

const epochOf = (iso: string): number | undefined => Date.parse(iso) || undefined;

/**
 * An item in progress, in two lines (#79). Over: its mark, number and title, and at the end how long it has run (its
 * worker's turn, else since the item last moved); under the pointer that clock gives its place to the worker's Open
 * and Stop. Under: what the worker does now in one line (the tool call its host reads, else its open tool call in the
 * review list, else its last report, else a word until its turn calls a tool), and its plan's progress
 * or its model. A worker that finished with a branch turns the row to the done mark, "Ready to merge" and
 * Merge, with no clock: nothing runs. `actions`: off in the phone's sheet, which has no pointer. `line`: what the
 * bot's host reads of the item's running session (#109).
 */
function WorkingItemRow({
	item,
	worker,
	line,
	actions,
	onOpen,
}: {
	item: ListedItem;
	worker: BotWorker | undefined;
	line: ItemLiveLine | undefined;
	actions: boolean;
	onOpen: () => void;
}) {
	const t = useT();
	const live = useWorkerLive(worker, line);
	const name = `#${item.number} ${item.title}`;
	const { stop, stopping } = useWorkerStop(worker);
	const merge = useWorkerMerge(worker, name);
	const atWork = worker?.state === "working";
	const review = worker?.state === "idle" && Boolean(worker.branch);
	const since = review
		? undefined
		: ((atWork ? (live.since ?? epochOf(worker.since)) : line?.since) ?? epochOf(item.updatedAt));
	const activity = review
		? t("bots.inspector.itemReview")
		: live.stopping
			? t("workBoard.opened.stopping")
			: (live.call ??
				(atWork || line
					? (live.step ?? live.report ?? t("bots.inspector.itemWorking"))
					: worker
						? (live.report ?? t("bots.workers.state.idle"))
						: t("bots.inspector.itemWorking")));
	const side = review ? null : (live.progress ?? live.model);
	const opens = worker !== undefined && workerOpens(worker);
	const quick = actions && worker !== undefined && (opens || stop !== undefined);
	return (
		<li
			className="group/row relative flex min-w-0 gap-2 rounded-(--sc-radius-sm) px-2 py-1 hover:bg-(--sc-hover)"
			data-inspector-item-state={review ? "review" : "working"}
			data-inspector-open-item={item.id}
		>
			<span className="flex h-lh shrink-0 items-center text-sc-sm">
				{review ? (
					<Check aria-hidden className="size-3.5 text-(--sc-success)" />
				) : (
					<ItemStatusIcon live={atWork || line !== undefined || itemLive(item)} status="working" />
				)}
			</span>
			<span className="min-w-0 flex-1">
				<span className="flex min-w-0 items-center gap-2">
					{/* The row's one click target: its `after` covers both lines; the controls sit above it. */}
					<LinkButton
						className="block min-w-0 flex-1 truncate text-sc-sm text-(--sc-text)! no-underline! after:absolute after:inset-0 after:rounded-(--sc-radius-sm)"
						data-row-hit=""
						onClick={onOpen}
						title={name}
						tone="inherit"
					>
						<span className="text-(--sc-text-subtle) tabular-nums">#{item.number}</span> {item.title}
					</LinkButton>
					{(since !== undefined || quick) && (
						// One cell for the clock and the actions that take its place: as wide as the wider, so nothing moves.
						<span className="grid h-lh shrink-0 content-center items-center justify-items-end text-sc-sm">
							{since !== undefined && (
								<span
									className={cx(
										"[grid-area:1/1] text-sc-xs text-(--sc-text-subtle) tabular-nums",
										quick && "group-hover/row:invisible group-has-[:focus-visible]/row:invisible",
									)}
								>
									<Elapsed since={since} />
								</span>
							)}
							{quick && (
								<span
									className="pointer-events-none relative z-(--sc-z-raised) -mr-1.5 flex items-center gap-0.5 opacity-0 transition-opacity duration-(--sc-duration-fast) [grid-area:1/1] group-hover/row:pointer-events-auto group-hover/row:opacity-100 group-has-[:focus-visible]/row:pointer-events-auto group-has-[:focus-visible]/row:opacity-100"
									data-inspector-item-actions
								>
									{opens && (
										<IconButton
											className="text-(--sc-text-subtle)"
											icon={<ArrowUpRight />}
											label={t("bots.inspector.workerOpen")}
											onClick={() => openWorker(worker)}
											size="sm"
										/>
									)}
									{stop && (
										<IconButton
											className="text-(--sc-text-subtle)"
											icon={<StopGlyph />}
											label={t("bots.inspector.workerStop")}
											loading={stopping}
											onClick={stop}
											size="sm"
										/>
									)}
								</span>
							)}
						</span>
					)}
				</span>
				<span className="flex min-w-0 items-center gap-2 text-sc-xs text-(--sc-text-muted)">
					<span className="min-w-0 flex-[1_1_auto] truncate" data-inspector-item-activity>
						{activity}
					</span>
					{side && (
						// What it does now is the line; a long model name gives way first.
						<span
							className="max-w-2/5 flex-none truncate text-(--sc-text-subtle) tabular-nums"
							data-inspector-item-side
						>
							{side}
						</span>
					)}
					{review && merge && (
						<Button
							className="relative z-(--sc-z-raised)"
							icon={<GitMerge />}
							onClick={merge}
							size="sm"
							variant="secondary"
						>
							{t("bots.inspector.workerMerge")}
						</Button>
					)}
				</span>
			</span>
		</li>
	);
}

function Workers({ bot }: { bot: Bot }) {
	const t = useT();
	const workers = useMemo(() => {
		const active = [...(bot.workers ?? [])].reverse().filter(worker => worker.state !== "closed");
		const rank = (worker: BotWorker) => (worker.state === "working" ? 0 : worker.state === "idle" ? 1 : 2);
		return active.sort((a, b) => rank(a) - rank(b));
	}, [bot.workers]);
	const itemTitle = useWorkerItemTitles(bot, workers);
	const [all, setAll] = useState(false);
	if (workers.length === 0) return null;
	const running = workers.filter(worker => worker.state === "working").length;
	const done = workers.filter(worker => worker.state === "idle").length;
	const shown = all ? workers : workers.slice(0, 5);
	return (
		<PanelSection
			end={t("bots.inspector.workersSummary", { running, done })}
			figure={workers.length}
			label={t("bots.workers.title")}
			name="workers"
		>
			<ul className="flex flex-col" data-bot-workers>
				{shown.map(worker => (
					<WorkerRow itemTitle={itemTitle(worker)} key={worker.session} worker={worker} />
				))}
			</ul>
			{workers.length > shown.length && (
				<Button className="-ml-2" onClick={() => setAll(true)} size="sm" variant="ghost">
					{t("bots.showMore", { count: workers.length - shown.length })}
				</Button>
			)}
		</PanelSection>
	);
}

function Routines({ bot, sheet }: { bot: Bot; sheet: boolean }) {
	const t = useT();
	const schedules = useSchedulesOf(bot.device);
	const rows = botAutomations(bot, schedules);
	const label = (row: (typeof rows)[number]) =>
		row.own === "lookAround"
			? t("bots.automations.lookAround")
			: row.own === "tidy"
				? t("bots.automations.tidy")
				: automationName(row.schedule.name, bot.name);
	// Settings › Schedules is this computer's: a paired host's bot's routines are listed here only.
	const openSchedules = bot.device ? undefined : () => useUiStore.getState().openSettings("schedules");
	const list = rows.length > 0 && (
		<ul className="-mx-2 flex flex-col" data-bot-automations>
			{rows.map(row => (
				<li key={row.schedule.id}>
					<ListRow
						leading={
							row.state === "failed" ? (
								<CircleAlert aria-hidden className="text-(--sc-danger)" />
							) : row.state === "running" ? (
								<WorkingArc state="background" />
							) : row.own ? (
								<Clock aria-hidden />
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
	if (sheet) {
		// Nothing to open: a bot without routines says so in the Home's own section on a wide window only.
		if (!list) return null;
		const next = rows.find(row => row.state === "scheduled" && row.next)?.next;
		return (
			<SheetFold
				icon={<Repeat aria-hidden />}
				label={t("bots.inspector.routines")}
				name="routines"
				summary={next ? formatClock(next) : rows.length}
			>
				{list}
			</SheetFold>
		);
	}
	return (
		<PanelSection
			end={
				openSchedules && (
					<LinkButton onClick={openSchedules} tone="muted">
						{t("bots.inspector.schedules")}
						<ArrowUpRight aria-hidden className="ms-0.5 inline size-3 align-[-0.125em]" />
					</LinkButton>
				)
			}
			figure={rows.length}
			label={t("bots.inspector.routines")}
			name="routines"
		>
			{list}
		</PanelSection>
	);
}

function Identity({ bot, sheet }: { bot: Bot; sheet: boolean }) {
	const t = useT();
	const files = [
		{ file: "soul" as const, name: "SOUL.md", detail: t("bots.inspector.soul"), icon: <FileText aria-hidden /> },
		{ file: "memory" as const, name: "MEMORY", detail: t("bots.inspector.memory"), icon: <Brain aria-hidden /> },
	];
	const list = (
		<ul className="-mx-2 flex flex-col">
			{files.map(entry => (
				<li key={entry.file}>
					<ListRow
						leading={entry.icon}
						meta={<span className="text-sc-xs text-(--sc-text-subtle)">{entry.detail}</span>}
						onClick={() => openBotFile(bot.id, entry.file, bot.device)}
						rowProps={{ "data-bot-identity": entry.file }}
						size="sm"
						title={<span className="font-mono">{entry.name}</span>}
					/>
				</li>
			))}
		</ul>
	);
	if (sheet)
		return (
			<SheetFold
				icon={<Brain aria-hidden />}
				label={t("bots.inspector.identity")}
				name="identity"
				summary="SOUL · MEMORY"
			>
				{list}
			</SheetFold>
		);
	return (
		<PanelSection label={t("bots.inspector.identity")} name="identity">
			{list}
		</PanelSection>
	);
}

export function BotInspectorHome({
	bot,
	sheet = false,
	sheetHead,
	sheetWork,
}: {
	bot: Bot;
	sheet?: boolean;
	/** The phone sheet's first line over the sections (the usage meters); an opened item's page draws none. */
	sheetHead?: ReactNode;
	/** The phone sheet's own rows of the chat's work (the board's zones), under Workers and over the folded lines. */
	sheetWork?: ReactNode;
}) {
	const t = useT();
	const state = useBotsStore(s => s.state);
	const owner = panelItemsOwner(bot);
	const opened = useItemsUi(s => s.open[owner] ?? null);
	const epoch = useBotsStore(() => itemEpoch(bot.device ?? null));
	const items = listedBotItems(state, bot.device, bot.id);
	const counts = useBotsStore(() => itemCounts(bot.device, bot.id));
	const online = useBotsStore(s => s.hostLive(bot.device));
	const open = items.filter(item => !item.closedAt && !isClosed(item.status));
	const needs = itemsNeedingYou(open, null, Date.now());
	const rest = workingFirst(open.filter(item => !needs.includes(item)));
	const done = useDoneItems(
		bot,
		online,
		items,
		counts?.closedTotal ? JSON.stringify([bot.device, bot.id, epoch, counts.archiveRevision]) : null,
	);
	const [earlier, setEarlier] = useState(false);
	// A worker's open tool call, report and model come with main's review list of the chat that opened it: pushed on
	// every change, and read once here for a panel opened after the last push.
	const chatTab = useBotChatTab();
	const linkedAtWork = rest.some(item => item.status === "working" && itemWorker(item, bot)?.state === "working");
	// What each worker does now, from the bot's host: asked while an item is in progress and the host is reachable.
	const hasLinkedWork = rest.some(
		item =>
			item.status === "working" &&
			("events" in item ? item.links.some(link => link.kind === "session") : item.sessionLinks.length > 0),
	);
	const liveLines = useItemsLive(bot.id, bot.device, online && !opened && hasLinkedWork);
	useEffect(() => {
		ensureAgentReviewSubscription();
		if (chatTab && linkedAtWork) void useAgentReviewStore.getState().refresh(chatTab);
	}, [chatTab, linkedAtWork]);
	const recentDone = done.rows.slice(0, RECENT_DONE);
	const earlierDone = done.rows.slice(RECENT_DONE);
	const order = [...needs, ...rest, ...recentDone, ...(earlier ? earlierDone : [])].map(item =>
		itemPlace(bot.id, bot.device, item.id),
	);
	const [openedBot, openedId] = opened ? parseItemPlace(botPageKey(bot.id, bot.device), opened) : ["", null];
	if (openedId != null && openedBot === botPageKey(bot.id, bot.device))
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
	const itemRow = (item: ListedItem) => {
		const closed = item.status === "done";
		const openHere = () => openItem(owner, itemPlace(bot.id, bot.device, item.id));
		if (item.status === "working")
			return (
				<WorkingItemRow
					actions={!sheet}
					item={item}
					key={item.id}
					line={liveLines.get(item.id)}
					onOpen={openHere}
					worker={itemWorker(item, bot)}
				/>
			);
		return (
			<li key={item.id}>
				<ListRow
					leading={<ItemStatusIcon live={itemLive(item)} status={item.status} />}
					// A done row's mark says it: it carries no status word, and its title steps back.
					meta={
						closed ? undefined : (
							<span className="text-sc-xs text-(--sc-text-subtle)">{t(`bots.items.status.${item.status}`)}</span>
						)
					}
					onClick={openHere}
					rowProps={closed ? { "data-inspector-done-item": item.id } : { "data-inspector-open-item": item.id }}
					size="sm"
					title={
						<span className={closed ? "text-(--sc-text-muted)" : undefined}>
							<span className="text-(--sc-text-subtle) tabular-nums">#{item.number}</span> {item.title}
						</span>
					}
					titleText={`#${item.number} ${item.title}`}
				/>
			</li>
		);
	};
	const hasRows = rest.length > 0 || recentDone.length > 0;
	// In progress, then waiting, all of them; under them the three latest done, the earlier ones behind one line.
	const itemRows = hasRows ? (
		<>
			{rest.length > 0 && (
				<ul className="-mx-2 flex flex-col" data-inspector-items>
					{rest.map(itemRow)}
				</ul>
			)}
			{recentDone.length > 0 && (
				<ul className="-mx-2 flex flex-col" data-inspector-done-items>
					{recentDone.map(itemRow)}
				</ul>
			)}
			{earlierDone.length > 0 && (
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
						{t(earlier ? "bots.inspector.doneLess" : "bots.inspector.doneMore", { count: earlierDone.length })}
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
	const doneCount = done.complete ? done.rows.length : "—";
	// The screen's one white button: the first quick reply of the first question.
	const firstAsking = needs.find(item => (item.question?.options.length ?? 0) > 0)?.id;
	return (
		<div
			className="flex min-w-0 flex-col overflow-auto pb-3"
			data-inspector-bot={bot.id}
			data-inspector-sheet={sheet || undefined}
		>
			{sheetHead}
			{needs.length > 0 && (
				<PanelSection figure={needs.length} label={t("bots.needs.title")} name="needs">
					<ul className="flex flex-col gap-3.5" data-inspector-needs>
						{needs.map(item => (
							<NeedRow bot={bot} item={item} key={item.id} primary={item.id === firstAsking} />
						))}
					</ul>
				</PanelSection>
			)}
			<Workers bot={bot} />
			{sheetWork}
			{sheet && hasRows ? (
				<SheetFold
					icon={<ListTodo aria-hidden />}
					label={t("bots.pane.items")}
					name="items"
					summary={
						<span data-inspector-done>
							{rest.length} · {t("bots.inspector.itemsDone")} {doneCount}
						</span>
					}
				>
					{itemRows}
				</SheetFold>
			) : (
				<PanelSection label={t("bots.pane.items")} name="items">
					{itemRows ??
						(needs.length === 0 && (
							<EmptyState
								description={t("panel.inspector.emptyItems", { name: bot.name })}
								icon={<ListChecks />}
								size="row"
								title={t("bots.items.empty.title")}
							/>
						))}
				</PanelSection>
			)}
			<Routines bot={bot} sheet={sheet} />
			<Identity bot={bot} sheet={sheet} />
		</div>
	);
}
