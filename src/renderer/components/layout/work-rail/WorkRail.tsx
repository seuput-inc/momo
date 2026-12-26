/**
 * The work rail (#48, the 5.2 work surface step 2, sheets B1/B2/C1): "one fact, one place". While the side panel shows
 * (a wide window) the session's work lives there and nothing about it is drawn around the composer: no strip, no
 * island row, 0 px. While the panel is closed or hidden (a narrow window, a split pane, a phone), the same facts fold
 * into the composer's own first line, inside its border: 32 px (30 px as the compact line) over one hairline.
 *
 * The rail shows only while there is work to act on or watch (#73), else nothing, 0 px: a bot's chat with an item
 * waiting on the owner, a worker at work, a branch to merge or an item in progress (`BotRailModel.empty`; planned
 * items and routines alone do not raise it); a session with an open todo, changes, a running or failed check, a port or an agent
 * (`sessionRailActive`; a clean branch's name alone does not). The panel's own button still opens the panel or sheet.
 *
 * - A bot's chat counts running workers, items needing attention (including questions), planned/waiting items
 *   and branches to merge. The rate is the average across workers streaming now. The wide rail also keeps Reply,
 *   Merge and the routines. Questions with their own dock keep their quick replies there.
 * - A project session (B2): `branch ↑N | ◌ N/M current todo | +A −D | ✓ N/M | ● :port | Agents N`, each part opening
 *   the panel's view that holds it (Work, Changes, Checks, Preview) or the sidebar's agents.
 * - Any rail narrower than `COMPACT_RAIL_PX` (C1; #415: one switch, the rail's own width, so a phone and a desktop
 *   window made narrow draw the same line and sheet): one summary line over a full 1 px hairline, its facts parted by middle dots and never left blank (a
 *   bot's status counts and speed; a session's `branch ↑N · ◌ Todos N/M · +A −D · Agents N`, the branch alone giving way), ending in a
 *   chevron. The whole line is one way in (#121, the owner's phone: the chevron used to open the board as a second
 *   card over the line while the line opened a sheet): a tap or a swipe up opens the one bottom sheet
 *   (`WorkRailSheet`): the usage meters, the panel's own view and the board's zones that view does not list, at touch
 *   size.
 *
 * - A bot group's room (#1049) has the same rail over its members' work added up (`rooms/RoomRail.tsx`): the frame,
 *   the line and the counts are these, its sheet and panel list the group's items.
 *
 * While the rail counts workers or child sessions, whatever its width, the transcript draws no line per child at work
 * (#72, #415: `railSaysWorkers`, as beside the open panel): the rail and the sheet or panel it opens list them.
 *
 * Parts are type alone, parted by vertical hairlines: no pill, no fill, only the `--sc-*` state dots and marks. A rail
 * that is not compact ends in the work board's disclosure (`WorkBoardHost`), which opens the board above the
 * composer. The
 * rail marks its pane (`data-work-rail`) so the dock's twins of what it says (the todo card's peek, the island) step
 * aside without a `:has()` on the pane.
 */
import { Bot as BotIcon, Check, ChevronUp, FileDiff, GitBranch, GitMerge, Repeat, X } from "lucide-react";
import {
	lazy,
	type MouseEvent,
	type ReactNode,
	type RefObject,
	Suspense,
	useEffect,
	useLayoutEffect,
	useMemo,
	useRef,
	useState,
} from "react";
import { type Bot, type BotWorker, itemsNeedingYou } from "../../../../shared/bots";
import type { ListedItem } from "../../../../shared/items-v2";
import { PHONE_WIDTH_PX } from "../../../hooks/shell-queries";
import { useBackgroundJobs } from "../../../hooks/use-background-jobs";
import { useBotHome } from "../../../hooks/use-bot-home";
import { revealBotPanel } from "../../../hooks/use-chat-inspector";
import { useWorkerItemTitles } from "../../../hooks/use-item-links";
import { useOpenedChildren } from "../../../hooks/use-opened-children";
import { railSaysWorkers, usePanelHoldsWork } from "../../../hooks/use-panel-holds-work";
import { useBotsAvailable } from "../../../lib/bots-source";
import { idleChunk } from "../../../lib/chunk-load";
import { handToTab } from "../../../lib/composer-handoff";
import { cx } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { useTabRpc } from "../../../lib/tab-rpc";
import { useReviewOnMount } from "../../../stores/agent-review";
import { botOfFolder, botOfSession, listedBotItems, useBotsStore } from "../../../stores/bots";
import { useRuntimeTabId } from "../../../stores/session-runtime-context";
import { revealSidebarSubagents } from "../../../stores/sidebar-subagents";
import { useSubagentsStore } from "../../../stores/subagents";
import { useTabsStore } from "../../../stores/tabs";
import { useTodoStore } from "../../../stores/todo";
import { type InspectorTab, useUiStore } from "../../../stores/ui";
import { useWorkBoardStore } from "../../../stores/work-board";
import { botAutomations, useSchedulesOf } from "../../bots/bot-automations";
import { workerDisplayTitle } from "../../bots/bot-workers";
import { ItemStatusIcon } from "../../bots/items/ItemStatusGlyph";
import { isClosed } from "../../bots/items/item-model";
import { showBotItemInPanel } from "../../bots/items/item-place";
import { PanelErrorBoundary, StatusDot, WorkingArc } from "../../common";
import { type Repository, repositoryDiff, useRepository } from "../../panels/use-repository";
import { useBoardStatus } from "../work-board/board-status";
import { devServers } from "../work-board/session-board";
import { useRecentChecks } from "../work-board/use-turn-check";
import { type BotRailModel, botRailModel, sessionRailActive, todoRail, workerRate } from "./work-rail-model";

// The sheet holds the panel's views (BotInspectorHome, WorkSummaryPanel) and the board: loaded on the first tap, never
// on a phone's first screen.
const WorkRailSheet = lazy(() => import("./WorkRailSheet"));
// The wide rail's board disclosure (the compact line mounts none): off the phone's first screen, loaded at the first
// idle moment so a desktop pane draws it without waiting (scripts/check-main-bundle.ts).
const WorkBoardHost = idleChunk(
	() => import("../work-board/WorkBoard").then(module => module.WorkBoardHost),
	() => null,
).Component;

/** Subagent statuses at work or waiting for a follow-up: the agents the island counted. */
const LIVE_AGENT: Record<string, true> = { started: true, running: true, pending: true, idle: true, parked: true };

/** The bot whose chat this pane shows, if any (`useInspectorBot` follows the focused tab; the rail follows its pane). */
function usePaneBot(tabId: string | null): Bot | undefined {
	const enabled = useBotsAvailable();
	const tab = useTabsStore(state => (tabId ? state.tabs.find(entry => entry.id === tabId) : undefined));
	return useBotsStore(state =>
		enabled && tab
			? (botOfSession(state.state.bots, tab.sessionPath, tab.device) ??
				botOfFolder(state.state.bots, tab.cwd, tab.device))
			: undefined,
	);
}

function openPanel(tab: InspectorTab): void {
	useUiStore.getState().setPanelTab(tab);
}

/** One part of the rail: a button among the desktop parts, a plain span inside the summary line's one button. */
function Part({
	children,
	name,
	flex,
	act,
	label,
	onClick,
	line,
}: {
	children: ReactNode;
	name: string;
	flex?: boolean;
	/** One of the rail's two actions (Reply, Merge): the text's own color and weight. */
	act?: boolean;
	label?: string;
	onClick?: (event: MouseEvent<HTMLButtonElement>) => void;
	/** A fact of the summary line, never a button of its own. */
	line?: boolean;
}) {
	const className = cx("omp-work-rail-part", flex && "omp-work-rail-part--flex", act && "omp-work-rail-part--act");
	if (line || !onClick)
		return (
			<span
				className={className}
				data-rail-part={name}
				role={label ? "img" : undefined}
				aria-label={label}
				title={label}
			>
				{children}
			</span>
		);
	return (
		// controls-ok: a rail part is type alone between hairlines; the omp-work-rail-part class draws the control
		<button
			aria-label={label}
			className={className}
			data-rail-part={name}
			onClick={onClick}
			title={label}
			type="button"
		>
			{children}
		</button>
	);
}

/** An upward drag at least this long on the summary line pulls the sheet up, as a tap does. */
const SWIPE_UP_PX = 24;

/**
 * The compact rail: the one line, and the one sheet it opens (#121). The line ends in the chevron that says it opens
 * (tinted while something waits on the person); `status` is read aloud beside it. A tap or a swipe up opens the sheet.
 */
export function SummaryLine({
	children,
	facts,
	status,
	sheet: drawSheet,
}: {
	children: ReactNode;
	/** The facts name themselves: they are the button's name, after what it opens. */
	facts: boolean;
	status: { spoken: string | null; state: "waiting" | "working" | "idle" };
	/** The sheet, mounted from the first open on; `pane` is the session pane the line stands in. */
	sheet: (props: { open: boolean; onClose: () => void; pane: HTMLElement }) => ReactNode;
}) {
	const t = useT();
	const line = useRef<HTMLButtonElement>(null);
	const swipe = useRef<number | null>(null);
	const [sheet, setSheet] = useState(false);
	// The sheet's views are a lazy chunk: asked for at the first open, kept mounted after it for its exit.
	const [pane, setPane] = useState<HTMLElement | null>(null);
	const open = () => {
		setPane(line.current?.closest<HTMLElement>(".omp-session-pane") ?? document.body);
		setSheet(true);
	};
	return (
		<>
			{/* controls-ok: the whole summary line is one tap target that opens the work sheet */}
			<button
				aria-expanded={sheet}
				aria-haspopup="dialog"
				aria-label={facts ? undefined : t("workRail.openSheet")}
				className="omp-work-rail-line"
				data-rail-open-sheet=""
				data-state={status.state}
				onClick={open}
				onTouchEnd={event => {
					const from = swipe.current;
					swipe.current = null;
					const to = event.changedTouches[0]?.clientY;
					if (from !== null && to !== undefined && from - to >= SWIPE_UP_PX) open();
				}}
				onTouchStart={event => {
					swipe.current = event.touches[0]?.clientY ?? null;
				}}
				ref={line}
				type="button"
			>
				{facts && <span className="sr-only">{t("workRail.openSheet")}</span>}
				{children}
				<span aria-hidden className="omp-work-rail-open">
					<ChevronUp className="omp-work-rail-icon" />
				</span>
			</button>
			{status.spoken && (
				<span aria-live="polite" className="sr-only" data-rail-status="" role="status">
					{status.spoken}
				</span>
			)}
			{pane && (
				<PanelErrorBoundary>
					<Suspense fallback={null}>{drawSheet({ open: sheet, onClose: () => setSheet(false), pane })}</Suspense>
				</PanelErrorBoundary>
			)}
		</>
	);
}

/** The summary line of a session's or a bot's chat: the board's own words are its status, its sheet holds the board. */
function ChatLine({ children, bot }: { children: ReactNode; bot?: Bot }) {
	// The saved folds are read before the first open: the sheet's board starts each zone as they leave it.
	useEffect(() => {
		void useWorkBoardStore.getState().hydrate();
	}, []);
	return (
		<SummaryLine facts={!!bot} sheet={props => <WorkRailSheet bot={bot} {...props} />} status={useBoardStatus()}>
			{children}
		</SummaryLine>
	);
}

/**
 * Under this width the rail is the one summary line and its sheet, on every platform (#415): a desktop window made
 * narrow read the split parts as a cramped row of marks whose board hung over the transcript. The phone breakpoint's
 * width, measured on the rail itself so a narrow split pane counts too.
 */
export const COMPACT_RAIL_PX = PHONE_WIDTH_PX;

/** Whether the rail is narrower than `COMPACT_RAIL_PX`, read before the first paint and again on every resize. */
function useNarrowRail(root: RefObject<HTMLElement | null>): boolean {
	const [narrow, setNarrow] = useState(false);
	useLayoutEffect(() => {
		const element = root.current;
		if (!element) return;
		// A width of 0 is no layout yet (a hidden pane, a test document): the rail keeps its parts.
		const read = (width: number) => setNarrow(width > 0 && width < COMPACT_RAIL_PX);
		read(element.getBoundingClientRect().width);
		if (typeof ResizeObserver === "undefined") return;
		const observer = new ResizeObserver(entries => {
			const width = entries[0]?.contentRect.width;
			if (width !== undefined) read(width);
		});
		observer.observe(element);
		return () => observer.disconnect();
	}, [root]);
	return narrow;
}

/**
 * The rail's frame: the line and its pane mark. Its own width is the one switch, whatever the platform, pointer or
 * page (#415, the owner's rule: one responsive component, no second branch): narrower than `COMPACT_RAIL_PX` it draws
 * the one summary line (`line`) whose tap opens the one sheet; wider, the parts (`parts`), in a session's or a bot's
 * chat with the board's disclosure at their end (`BoardEnd`). Either way, while it names workers the transcript's lines per child step aside.
 */
export function RailFrame({
	line,
	parts,
	workersOf,
}: {
	/** The `SummaryLine` of a narrow rail, its facts parted by middle dots. */
	line: ReactNode;
	/** The desktop parts, each its own button. */
	parts: ReactNode;
	/** The tab whose workers the rail counts, while it counts any: the transcript's lines per child step aside. */
	workersOf?: string | null;
}) {
	const t = useT();
	const root = useRef<HTMLDivElement>(null);
	const compact = useNarrowRail(root);
	useLayoutEffect(() => {
		const pane = root.current?.closest(".omp-session-pane");
		if (!pane) return;
		pane.setAttribute("data-work-rail", "");
		return () => pane.removeAttribute("data-work-rail");
	}, []);
	useLayoutEffect(() => (workersOf ? railSaysWorkers(workersOf) : undefined), [workersOf]);
	return (
		<div
			aria-label={t("workRail.label")}
			className="omp-work-rail"
			data-compact={compact || undefined}
			data-work-rail-line=""
			ref={root}
			role="group"
		>
			{compact ? line : parts}
		</div>
	);
}

/** The board's disclosure, a wide rail's last part. */
function BoardEnd() {
	return (
		<span className="omp-work-rail-end">
			<WorkBoardHost />
		</span>
	);
}

/** The average speed of the workers streaming now; nothing while none is. */
export function RatePart({ workers, line, home }: { workers: readonly BotWorker[]; line: boolean; home: () => void }) {
	const t = useT();
	const average = workerRate(workers);
	if (!average) return null;
	const rate = `${average.estimated ? "~" : ""}${average.rate}`;
	return (
		<Part name="rate" line={line} label={t("chat.meter.average", { rate })} onClick={home}>
			<span className="text-(--sc-text-muted) tabular-nums">{t("chat.meter.rate", { rate })}</span>
		</Part>
	);
}

/** Keep the live clock and its renders inside the meter, mounted only while the rail reports work. */
function BotRate({ bot, line, home }: { bot: Bot; line: boolean; home: () => void }) {
	const online = useBotsStore(s => s.hostLive(bot.device));
	const snapshot = useBotHome(bot, { online, active: true, hasRunningWork: true });
	return snapshot.fresh && <RatePart home={home} line={line} workers={snapshot.workers} />;
}

/** A bot's work as its rail counts it, from its listed items and its workers; a group's rail adds its members' up. */
export function botRail(items: readonly ListedItem[], bot: Bot, routines = 0): BotRailModel<ListedItem> {
	const listed = items.filter(item => !item.closedAt && !isClosed(item.status));
	const needs = itemsNeedingYou(listed, null, Date.now());
	const working = listed.filter(item => item.status === "working").length;
	const waiting = listed.filter(item => item.status === "planned" || item.status === "waiting").length;
	return botRailModel({ waiting, needs, workers: bot.workers ?? [], routines, working });
}

/** What a bot, or a group's members together, have at hand: running, needing the person, waiting and to merge. */
export function BotCounts({
	model,
	line,
	home,
	onReply,
	onMerge,
}: {
	model: Pick<BotRailModel<unknown>, "running" | "needs" | "waiting" | "mergeable">;
	/** Facts of the summary line, never buttons of their own. */
	line: boolean;
	home: () => void;
	/** The wide rail's two actions, where there is something to act on. */
	onReply?: () => void;
	onMerge?: () => void;
}) {
	const t = useT();
	return (
		<>
			{model.running > 0 && (
				<Part line={line} label={t("workRail.running", { count: model.running })} name="running" onClick={home}>
					<ItemStatusIcon status="working" live />
					<b>{model.running}</b>
				</Part>
			)}
			{model.needs.length > 0 && (
				<Part line={line} label={t("workRail.needs", { count: model.needs.length })} name="needs" onClick={home}>
					<ItemStatusIcon status="needs_you" />
					<b>{model.needs.length}</b>
				</Part>
			)}
			{!line && onReply && (
				<Part act name="reply" onClick={onReply}>
					{t("workRail.reply")}
				</Part>
			)}
			{model.waiting > 0 && (
				<Part line={line} label={t("dock.island.waiting", { count: model.waiting })} name="waiting" onClick={home}>
					<ItemStatusIcon status="waiting" />
					<span>{model.waiting}</span>
				</Part>
			)}
			{model.mergeable.length > 0 && (
				<Part
					line={line}
					label={t("workRail.mergeReady", { count: model.mergeable.length })}
					name="merge-ready"
					onClick={home}
				>
					<GitMerge aria-hidden className="omp-work-rail-icon text-(--sc-success)" />
					<span>{model.mergeable.length}</span>
				</Part>
			)}
			{!line && onMerge && (
				<Part act name="merge" onClick={onMerge}>
					{t("workRail.merge")}
				</Part>
			)}
		</>
	);
}

function BotRail({ bot, tabId }: { bot: Bot; tabId: string | null }) {
	const t = useT();
	// The state itself, not the filtered list: a fresh array per read would re-render without end.
	const botsState = useBotsStore(state => state.state);
	const items = useMemo(() => listedBotItems(botsState, bot.device, bot.id), [botsState, bot.device, bot.id]);
	const schedules = useSchedulesOf(bot.device);
	const routines = botAutomations(bot, schedules).length;
	const model = useMemo(() => botRail(items, bot, routines), [items, bot, routines]);
	const itemTitle = useWorkerItemTitles(bot, model.mergeable);
	const first = model.needs.find(item => !item.question);
	if (model.empty) return null;
	const home = () => revealBotPanel(bot);
	const reply = () => {
		if (first) showBotItemInPanel(bot, first.id);
	};
	const mergeable = model.mergeable[0];
	const merge = () => {
		if (!mergeable || !tabId) return;
		const title = workerDisplayTitle(mergeable, itemTitle(mergeable), t("bots.chats.untitled"));
		handToTab(tabId, {
			text: t("bots.inspector.workerMergeAsk", { title, branch: mergeable.branch ?? "" }),
			mode: "append",
		});
	};
	const counts = (line: boolean) => (
		<>
			<BotCounts
				home={home}
				line={line}
				model={model}
				onMerge={mergeable && tabId ? merge : undefined}
				onReply={first ? reply : undefined}
			/>
			{!line && model.routines > 0 && (
				<Part label={t("workRail.routines", { count: model.routines })} name="routines" onClick={home}>
					<Repeat aria-hidden className="omp-work-rail-icon text-(--sc-text-subtle)" />
					<span>{model.routines}</span>
				</Part>
			)}
			{bot.workers?.some(worker => worker.state === "working") && <BotRate bot={bot} line={line} home={home} />}
		</>
	);
	return (
		<RailFrame
			line={<ChatLine bot={bot}>{counts(true)}</ChatLine>}
			parts={
				<>
					{counts(false)}
					<span aria-hidden className="omp-work-rail-fill" />
					<BoardEnd />
				</>
			}
			workersOf={model.workers > 0 ? tabId : null}
		/>
	);
}

function ChecksMark({ failed, running }: { failed: boolean; running: boolean }) {
	if (running) return <WorkingArc state="turn" />;
	if (failed) return <X aria-hidden className="omp-work-rail-icon text-(--sc-danger)" />;
	return <Check aria-hidden className="omp-work-rail-icon text-(--sc-success)" />;
}

function SessionRail({ tabId }: { tabId: string | null }) {
	const t = useT();
	const rpc = useTabRpc();
	const repository: Repository = useRepository(rpc);
	const phases = useTodoStore(state => state.phases);
	const todo = useMemo(() => todoRail(phases), [phases]);
	const checks = useRecentChecks();
	const jobs = useBackgroundJobs();
	const port = useMemo(() => devServers(jobs)[0], [jobs]);
	const opened = useOpenedChildren(tabId);
	// Asked here, where nothing may be drawn yet: a page that holds no tab of the sessions this one opened (a phone
	// viewing it) knows them only from this list, and the line and board that also ask mount only once the rail shows.
	useReviewOnMount(tabId);
	const subagents = useSubagentsStore(state => {
		let count = 0;
		for (const agent of state.subagents.values()) if (LIVE_AGENT[agent.status]) count++;
		return count;
	});
	// The sessions this one opened that run or wait: the transcript's lines per child, which the rail replaces.
	const children = opened.counts.running + opened.counts.waiting;
	const agents = subagents + children;
	const { changes, compare } = repository;
	const branch = changes?.isRepo ? (changes.head?.branch ?? t("work.summary.worktree.detached")) : null;
	const ahead = compare?.ahead ?? 0;
	const diff = repositoryDiff(repository);
	const passed = checks.filter(check => check.state === "passed").length;
	const checksFailed = checks.some(check => check.state === "failed");
	const checksRunning = checks.some(check => check.state === "running");
	const diffText = (
		<span className="font-mono">
			<span data-diff="added">+{diff.added}</span> <span data-diff="removed">−{diff.removed}</span>
		</span>
	);
	const active = sessionRailActive({
		todo,
		files: diff.files,
		ahead,
		behind: compare?.behind ?? 0,
		checks,
		port: !!port,
		agents,
	});
	if (!active) return null;
	// The summary line names the todos, the changes and the agents; a running or failed check or a port alone also
	// raises the rail (`sessionRailActive`), and with none of those three to say the line says them, never nothing.
	const nothingElse = !todo && diff.files === 0 && agents === 0;
	const line = (
		<>
			{branch && (
				<Part flex name="branch" line>
					<GitBranch aria-hidden className="omp-work-rail-icon text-(--sc-text-subtle)" />
					<span className="omp-work-rail-branch font-mono">{branch}</span>
					{ahead > 0 && <span className="omp-work-rail-faint font-mono">↑{ahead}</span>}
				</Part>
			)}
			{todo && (
				<Part name="todos" line>
					{todo.active ? <WorkingArc state="turn" /> : null}
					<b>{t("workRail.todos", { done: todo.done, total: todo.total })}</b>
				</Part>
			)}
			{diff.files > 0 && (
				<Part name="diff" line>
					{diffText}
				</Part>
			)}
			{agents > 0 && (
				<Part name="agents" line>
					<span>{t("workRail.agents", { count: agents })}</span>
				</Part>
			)}
			{nothingElse && (checksFailed || checksRunning) && (
				<Part name="checks" line>
					<ChecksMark failed={checksFailed} running={checksRunning} />
					<span>{t("workRail.checks", { passed, total: checks.length })}</span>
				</Part>
			)}
			{nothingElse && port && (
				<Part name="port" line>
					<StatusDot decorative tone="success" />
					<span className="font-mono">:{new URL(port.url).port}</span>
				</Part>
			)}
		</>
	);
	return (
		<RailFrame
			line={<ChatLine>{line}</ChatLine>}
			parts={
				<>
					{branch && (
						<Part
							label={[branch, ahead > 0 ? t("workRail.ahead", { count: ahead }) : ""]
								.filter(Boolean)
								.join(" · ")}
							name="branch"
							onClick={() => openPanel("work")}
						>
							<GitBranch aria-hidden className="omp-work-rail-icon text-(--sc-text-subtle)" />
							<span className="omp-work-rail-branch font-mono">{branch}</span>
							{ahead > 0 && <span className="omp-work-rail-faint font-mono">↑{ahead}</span>}
						</Part>
					)}
					{todo && (
						<Part
							flex
							label={`${t("workRail.todos", { done: todo.done, total: todo.total })}${todo.active ? ` · ${todo.active}` : ""}`}
							name="todos"
							onClick={() => openPanel("work")}
						>
							{todo.active ? (
								<WorkingArc state="turn" />
							) : (
								<Check aria-hidden className="omp-work-rail-icon text-(--sc-text-subtle)" />
							)}
							<b className="font-mono">
								{todo.done}/{todo.total}
							</b>
							{(todo.active ?? todo.next) && (
								<span className="omp-work-rail-quiet">{todo.active ?? todo.next}</span>
							)}
						</Part>
					)}
					{diff.files > 0 && (
						<Part
							label={t("workRail.changes", { files: diff.files, added: diff.added, removed: diff.removed })}
							name="diff"
							onClick={() => openPanel("diff")}
						>
							<FileDiff aria-hidden className="omp-work-rail-icon text-(--sc-text-subtle)" />
							{diffText}
						</Part>
					)}
					{checks.length > 0 && (
						<Part
							label={t("workRail.checks", { passed, total: checks.length })}
							name="checks"
							onClick={() => openPanel("checks")}
						>
							<ChecksMark failed={checksFailed} running={checksRunning} />
							<span className="font-mono">
								{passed}/{checks.length}
							</span>
						</Part>
					)}
					{port && (
						<Part
							label={t("workRail.port", { port: new URL(port.url).port })}
							name="port"
							onClick={() => useUiStore.getState().openPreview(port.url)}
						>
							<StatusDot decorative tone="success" />
							<span className="font-mono">:{new URL(port.url).port}</span>
						</Part>
					)}
					{agents > 0 && tabId && (
						<Part
							label={t("workRail.agents", { count: agents })}
							name="agents"
							onClick={() => revealSidebarSubagents(tabId)}
						>
							<BotIcon aria-hidden className="omp-work-rail-icon text-(--sc-text-subtle)" />
							<span className="font-mono">{agents}</span>
						</Part>
					)}
					{!todo && <span aria-hidden className="omp-work-rail-fill" />}
					<BoardEnd />
				</>
			}
			workersOf={children > 0 ? tabId : null}
		/>
	);
}

function PaneRail() {
	const runtimeTabId = useRuntimeTabId();
	const activeTabId = useTabsStore(state => state.activeTabId);
	const tabId = runtimeTabId ?? activeTabId;
	const bot = usePaneBot(tabId);
	return bot ? <BotRail bot={bot} tabId={tabId} /> : <SessionRail tabId={tabId} />;
}

/** The composer's first line while the side panel is closed; nothing (0 px) while it shows. */
export function WorkRail() {
	if (usePanelHoldsWork()) return null;
	return (
		<PanelErrorBoundary>
			<PaneRail />
		</PanelErrorBoundary>
	);
}
