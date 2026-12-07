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
 *   A row opens the item in place.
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
import { type ReactNode, useEffect, useMemo, useState } from "react";
import { type Bot, type BotWorker, itemsNeedingYou } from "../../../shared/bots";
import { activityAt } from "../../../shared/item-activity";
import type { ItemsV2Request, ListedItem } from "../../../shared/items-v2";
import { useWorkerItemTitles } from "../../hooks/use-item-links";
import { handToTab } from "../../lib/composer-handoff";
import { formatClock } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { abortActiveTurn } from "../../lib/messages";
import { createTabRpc } from "../../lib/tab-rpc";
import { itemCounts, itemEpoch, listedBotItems, useBotsStore } from "../../stores/bots";
import { cachedItemQuery, queryItems } from "../../stores/item-query";
import { useRuntimeTabId } from "../../stores/session-runtime-context";
import { ensureTabRuntime } from "../../stores/tab-runtime";
import { useTabsStore } from "../../stores/tabs";
import { toastError } from "../../stores/toast";
import { useUiStore } from "../../stores/ui";
import { Button, EmptyState, IconButton, LinkButton, ListRow, PanelSection, StatusDot, WorkingArc } from "../common";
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

function WorkerRow({ worker, itemTitle }: { worker: BotWorker; itemTitle?: string }) {
	const t = useT();
	// The bot's chat the panel follows: the merge is asked in its message box.
	const runtimeTab = useRuntimeTabId();
	const activeTab = useTabsStore(state => state.activeTabId);
	const chatTab = runtimeTab ?? activeTab;
	const [stopping, setStopping] = useState(false);
	const working = worker.state === "working";
	const finished = worker.state === "idle";
	const stop = async () => {
		if (!worker.tabId) return;
		setStopping(true);
		try {
			await abortActiveTurn(createTabRpc(ensureTabRuntime(worker.tabId).command), worker.tabId, "agents-page");
		} catch (cause) {
			toastError({ title: t("bots.inspector.workerStopFailed"), error: cause });
		} finally {
			setStopping(false);
		}
	};
	// The item it works on names it; a worker no item names keeps its session's title (#71).
	const title = itemTitle || worker.title || t("bots.chats.untitled");
	const stateWord = WORKER_STATE_WORDS[worker.state] ? t(`bots.workers.state.${worker.state}`) : null;
	const merge =
		finished && worker.branch && chatTab
			? () =>
					handToTab(chatTab, {
						text: t("bots.inspector.workerMergeAsk", { title, branch: worker.branch ?? "" }),
						mode: "append",
					})
			: undefined;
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
			{working && worker.tabId && (
				<IconButton
					className="text-(--sc-text-subtle)"
					icon={<StopGlyph />}
					label={t("bots.inspector.workerStop")}
					loading={stopping}
					onClick={() => void stop()}
					size="sm"
				/>
			)}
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

export function BotInspectorHome({ bot, sheet = false }: { bot: Bot; sheet?: boolean }) {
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
					onClick={() => openItem(owner, itemPlace(bot.id, bot.device, item.id))}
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
				<PanelSection
					end={
						<span className="tabular-nums" data-inspector-done>
							{t("bots.inspector.itemsDone")} {doneCount}
						</span>
					}
					figure={rest.length}
					label={t("bots.pane.items")}
					name="items"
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
				</PanelSection>
			)}
			<Routines bot={bot} sheet={sheet} />
			<Identity bot={bot} sheet={sheet} />
		</div>
	);
}
