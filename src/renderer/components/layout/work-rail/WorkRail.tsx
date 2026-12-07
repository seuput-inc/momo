/**
 * The work rail (#48, the 5.2 work surface step 2, sheets B1/B2/C1): "one fact, one place". While the side panel shows
 * (a wide window) the session's work lives there and nothing about it is drawn around the composer: no strip, no
 * island row, 0 px. While the panel is closed or hidden (a narrow window, a split pane, a phone), the same facts fold
 * into the composer's own first line, inside its border: 32 px (30 px on a phone) over one hairline.
 *
 * The rail shows only while there is work to act on or watch (#73), else nothing, 0 px: a bot's chat with a question,
 * a worker at work, a branch to merge or an item in progress (`BotRailModel.empty`; planned items and routines alone
 * do not raise it); a session with an open todo, changes, a running or failed check, a port or an agent
 * (`sessionRailActive`; a clean branch's name alone does not). The panel's own button still opens the panel or sheet.
 *
 * - A bot's chat (B1): `● Needs you N  question | Reply | ◌ N | ⑂ N | Merge | ☰ N | ↻ N`: the workers at work, the
 *   branches to merge, the open items and the routines are a mark and a figure each, their words the part's name and
 *   tooltip. Reply (the first question's quick replies, or Reply yourself) and Merge (the merge asked in the bot's own message
 *   box, as the panel's Merge does) act from the rail in one click; every other part opens the panel on the bot's Home.
 * - A project session (B2): `branch ↑N | ◌ N/M current todo | +A −D | ✓ N/M | ● :port | Agents N`, each part opening
 *   the panel's view that holds it (Work, Changes, Checks, Preview) or the sidebar's agents.
 * - A phone (C1): one summary line over a full 1 px hairline, its facts parted by middle dots and never left blank (a
 *   bot's `● Needs you N · question · Workers N`, else `◌ Workers N · the item or title of the newest one at work ·
 *   Items M`; a session's `branch ↑N · ◌ Todos N/M · +A −D · Agents N`, the branch alone giving way), ending in a
 *   chevron. The whole line is one way in (#121, the owner's phone: the chevron used to open the board as a second
 *   card over the line while the line opened a sheet): a tap or a swipe up opens the one bottom sheet
 *   (`WorkRailSheet`): the usage meters, the panel's own view and the board's zones that view does not list, at touch
 *   size. While it names the workers, the transcript draws no line per child at work (#72: `railSaysWorkers`, as
 *   beside the open panel).
 *
 * Parts are type alone, parted by vertical hairlines: no pill, no fill, only the `--sc-*` state dots and marks. Off a
 * phone the rail's last part is the work board's disclosure (`WorkBoardHost`), which opens the board above the
 * composer. The
 * rail marks its pane (`data-work-rail`) so the dock's twins of what it says (the todo card's peek, the island) step
 * aside without a `:has()` on the pane.
 */
import {
	Bot as BotIcon,
	Check,
	ChevronUp,
	FileDiff,
	GitBranch,
	GitMerge,
	ListTodo,
	Repeat,
	Rocket,
	X,
} from "lucide-react";
import {
	lazy,
	type MouseEvent,
	type ReactNode,
	Suspense,
	useEffect,
	useLayoutEffect,
	useMemo,
	useRef,
	useState,
} from "react";
import { type Bot, itemsNeedingYou } from "../../../../shared/bots";
import { useBackgroundJobs } from "../../../hooks/use-background-jobs";
import { revealBotPanel } from "../../../hooks/use-chat-inspector";
import { useWorkerItemTitles } from "../../../hooks/use-item-links";
import { useOpenedChildren } from "../../../hooks/use-opened-children";
import { railSaysWorkers, usePanelHoldsWork } from "../../../hooks/use-panel-holds-work";
import { useShellMode } from "../../../hooks/use-shell-mode";
import { useBotsAvailable } from "../../../lib/bots-source";
import { handToTab } from "../../../lib/composer-handoff";
import { cx } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { useTabRpc } from "../../../lib/tab-rpc";
import { botOfFolder, botOfSession, listedBotItems, useBotsStore } from "../../../stores/bots";
import { useRuntimeTabId } from "../../../stores/session-runtime-context";
import { revealSidebarSubagents } from "../../../stores/sidebar-subagents";
import { useSubagentsStore } from "../../../stores/subagents";
import { useTabsStore } from "../../../stores/tabs";
import { useTodoStore } from "../../../stores/todo";
import { type InspectorTab, useUiStore } from "../../../stores/ui";
import { useWorkBoardStore } from "../../../stores/work-board";
import { botAutomations, useSchedulesOf } from "../../bots/bot-automations";
import { isClosed, questionLine } from "../../bots/items/item-model";
import { showBotItemInPanel } from "../../bots/items/item-place";
import { sendComment } from "../../bots/items/item-store";
import { ContextMenu, type ContextMenuAnchor, PanelErrorBoundary, StatusDot, WorkingArc } from "../../common";
import { type Repository, repositoryDiff, useRepository } from "../../panels/use-repository";
import { devServers } from "../work-board/session-board";
import { useRecentChecks } from "../work-board/use-turn-check";
import { useBoardReveal, WorkBoardHost } from "../work-board/WorkBoard";
import { useBoardStatus } from "../work-board/WorkBoardChip";
import { botRailModel, sessionRailActive, todoRail } from "./work-rail-model";

// The sheet holds the panel's views (BotInspectorHome, WorkSummaryPanel) and the board: loaded on the first tap, never
// on the phone's first screen.
const WorkRailSheet = lazy(() => import("./WorkRailSheet"));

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

/** One part of the rail: a button on the desktop, a plain span inside the phone's one summary button. */
function Part({
	children,
	name,
	flex,
	act,
	label,
	onClick,
	phone,
}: {
	children: ReactNode;
	name: string;
	flex?: boolean;
	/** One of the rail's two actions (Reply, Merge): the text's own color and weight. */
	act?: boolean;
	label?: string;
	onClick?: (event: MouseEvent<HTMLButtonElement>) => void;
	phone: boolean;
}) {
	const className = cx("omp-work-rail-part", flex && "omp-work-rail-part--flex", act && "omp-work-rail-part--act");
	if (phone || !onClick)
		return (
			<span className={className} data-rail-part={name}>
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

/** The middle dot between two facts of the phone's line. */
const dot = (
	<span aria-hidden className="omp-work-rail-faint">
		·
	</span>
);

/** An upward drag at least this long on a phone's line pulls the sheet up, as a tap does. */
const SWIPE_UP_PX = 24;

/**
 * A phone's rail: the one line, and the one sheet it opens (#121). The line ends in the chevron that says it opens
 * (tinted while something waits on the person, a run's rocket before it); the board's own words are read aloud beside
 * it. A tap or a swipe up opens the sheet, and so does "show the run" (`revealWorkBoard`), on the run's zone.
 */
function PhoneLine({ children, bot }: { children: ReactNode; bot: Bot | undefined }) {
	const t = useT();
	const status = useBoardStatus();
	const reveal = useBoardReveal();
	const line = useRef<HTMLButtonElement>(null);
	const swipe = useRef<number | null>(null);
	const [sheet, setSheet] = useState(false);
	// The sheet's views are a lazy chunk: asked for at the first open, kept mounted after it for its exit.
	const [pane, setPane] = useState<HTMLElement | null>(null);
	const open = () => {
		setPane(line.current?.closest<HTMLElement>(".omp-session-pane") ?? document.body);
		setSheet(true);
	};
	// The saved folds are read before the first open: the sheet's board starts each zone as they leave it.
	useEffect(() => {
		void useWorkBoardStore.getState().hydrate();
	}, []);
	const shown = useRef(reveal);
	// biome-ignore lint/correctness/useExhaustiveDependencies: a reveal opens the sheet once, whatever `open` closes over.
	useEffect(() => {
		if (reveal === shown.current) return;
		shown.current = reveal;
		open();
	}, [reveal]);
	return (
		<>
			{/* controls-ok: the phone's whole summary line is one tap target that opens the work sheet */}
			<button
				aria-expanded={sheet}
				aria-haspopup="dialog"
				aria-label={t("workRail.openSheet")}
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
				{children}
				<span aria-hidden className="omp-work-rail-open">
					{status.run && <Rocket className="omp-work-rail-icon" data-rail-run="" />}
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
					<Suspense fallback={null}>
						<WorkRailSheet bot={bot} onClose={() => setSheet(false)} open={sheet} pane={pane} reveal={reveal} />
					</Suspense>
				</PanelErrorBoundary>
			)}
		</>
	);
}

/**
 * The rail's frame: the line and its pane mark; at its end the board's disclosure, or on a phone nothing of its own
 * (the whole line opens the one sheet that holds the board too).
 */
function RailFrame({
	children,
	phone,
	bot,
	workersOf,
}: {
	children: ReactNode;
	phone: boolean;
	bot: Bot | undefined;
	/** The tab whose workers the phone's line names, while it names any: the transcript's lines step aside. */
	workersOf?: string | null;
}) {
	const t = useT();
	const root = useRef<HTMLDivElement>(null);
	useLayoutEffect(() => {
		const pane = root.current?.closest(".omp-session-pane");
		if (!pane) return;
		pane.setAttribute("data-work-rail", "");
		return () => pane.removeAttribute("data-work-rail");
	}, []);
	useLayoutEffect(() => (phone && workersOf ? railSaysWorkers(workersOf) : undefined), [phone, workersOf]);
	return (
		<div
			aria-label={t("workRail.label")}
			className="omp-work-rail"
			data-phone={phone || undefined}
			data-work-rail-line=""
			ref={root}
			role="group"
		>
			{phone ? (
				<PhoneLine bot={bot}>{children}</PhoneLine>
			) : (
				<>
					{children}
					<span className="omp-work-rail-end">
						<WorkBoardHost />
					</span>
				</>
			)}
		</div>
	);
}

function BotRail({ bot, phone, tabId }: { bot: Bot; phone: boolean; tabId: string | null }) {
	const t = useT();
	// The state itself, not the filtered list: a fresh array per read would re-render without end.
	const botsState = useBotsStore(state => state.state);
	const items = useMemo(() => listedBotItems(botsState, bot.device, bot.id), [botsState, bot.device, bot.id]);
	const schedules = useSchedulesOf(bot.device);
	const routines = botAutomations(bot, schedules).length;
	const model = useMemo(() => {
		const open = items.filter(item => !item.closedAt && !isClosed(item.status));
		const needs = itemsNeedingYou(open, null, Date.now());
		const working = open.filter(item => item.status === "working").length;
		return botRailModel({ open, needs, workers: bot.workers ?? [], routines, working });
	}, [items, bot.workers, routines]);
	// The workers the rail names: the merges it asks for and, on a phone, the one at work.
	const named = useMemo(() => (model.lead ? [...model.mergeable, model.lead] : model.mergeable), [model]);
	const itemTitle = useWorkerItemTitles(bot, named);
	const [menu, setMenu] = useState<ContextMenuAnchor | null>(null);
	const first = model.needs[0];
	if (model.empty) return null;
	const home = () => revealBotPanel(bot);
	const question = first?.question;
	const reply = (event: MouseEvent<HTMLButtonElement>) => {
		if (!first) return;
		if (!question || question.options.length === 0) {
			showBotItemInPanel(bot, first.id);
			return;
		}
		const box = event.currentTarget.getBoundingClientRect();
		setMenu({ x: box.left, y: box.top });
	};
	const mergeable = model.mergeable[0];
	const merge = () => {
		if (!mergeable || !tabId) return;
		const title = itemTitle(mergeable) || mergeable.title || t("bots.chats.untitled");
		handToTab(tabId, {
			text: t("bots.inspector.workerMergeAsk", { title, branch: mergeable.branch ?? "" }),
			mode: "append",
		});
	};
	if (phone) {
		const leadTitle = model.lead ? itemTitle(model.lead) || model.lead.title : "";
		const asks = model.needs.length > 0;
		return (
			<RailFrame bot={bot} phone workersOf={model.workers > 0 ? tabId : null}>
				{asks && (
					<Part flex name="needs" phone>
						<StatusDot decorative tone="attention" />
						<b>{t("workRail.needs", { count: model.needs.length })}</b>
						{dot}
						{first && <span className="omp-work-rail-quiet">{questionLine(question?.text ?? first.title)}</span>}
					</Part>
				)}
				{model.workers > 0 && (
					<Part flex={!asks && !!leadTitle} name="workers" phone>
						{model.running > 0 ? <WorkingArc state="turn" /> : null}
						{asks ? (
							<span>{t("workRail.workers", { count: model.workers })}</span>
						) : (
							<b>{t("workRail.workers", { count: model.workers })}</b>
						)}
						{!asks && leadTitle && (
							<>
								{dot}
								<span className="omp-work-rail-quiet">{leadTitle}</span>
							</>
						)}
					</Part>
				)}
				{!asks && !model.lead && model.mergeable.length > 0 && (
					<Part name="merge-ready" phone>
						<span>{t("workRail.mergeReady", { count: model.mergeable.length })}</span>
					</Part>
				)}
				{!asks && model.items > 0 && (
					<Part name="items" phone>
						<span>{t("workRail.items", { count: model.items })}</span>
					</Part>
				)}
				{!asks && model.workers === 0 && model.routines > 0 && (
					<Part name="routines" phone>
						<span>{t("workRail.routines", { count: model.routines })}</span>
					</Part>
				)}
			</RailFrame>
		);
	}
	return (
		<RailFrame bot={bot} phone={false}>
			{first && (
				<>
					<Part flex label={t("workRail.openPanel")} name="needs" onClick={home} phone={false}>
						<StatusDot decorative tone="attention" />
						<b>{t("workRail.needs", { count: model.needs.length })}</b>
						<span className="omp-work-rail-quiet">{questionLine(question?.text ?? first.title)}</span>
					</Part>
					<Part act name="reply" onClick={reply} phone={false}>
						{t("workRail.reply")}
					</Part>
				</>
			)}
			{model.running > 0 && (
				<Part
					flex={!first}
					label={t("workRail.running", { count: model.running })}
					name="running"
					onClick={home}
					phone={false}
				>
					<WorkingArc state="turn" />
					<span>{model.running}</span>
				</Part>
			)}
			{model.mergeable.length > 0 && (
				<>
					<Part
						label={t("workRail.mergeReady", { count: model.mergeable.length })}
						name="merge-ready"
						onClick={home}
						phone={false}
					>
						<GitMerge aria-hidden className="omp-work-rail-icon text-(--sc-success)" />
						<span>{model.mergeable.length}</span>
					</Part>
					{tabId && (
						<Part act name="merge" onClick={merge} phone={false}>
							{t("workRail.merge")}
						</Part>
					)}
				</>
			)}
			{model.items > 0 && (
				<Part label={t("workRail.items", { count: model.items })} name="items" onClick={home} phone={false}>
					<ListTodo aria-hidden className="omp-work-rail-icon text-(--sc-text-subtle)" />
					<span>{model.items}</span>
				</Part>
			)}
			{model.routines > 0 && (
				<Part
					label={t("workRail.routines", { count: model.routines })}
					name="routines"
					onClick={home}
					phone={false}
				>
					<Repeat aria-hidden className="omp-work-rail-icon text-(--sc-text-subtle)" />
					<span>{model.routines}</span>
				</Part>
			)}
			<span aria-hidden className="omp-work-rail-fill" />
			{menu && first && question && (
				<ContextMenu
					ariaLabel={t("workRail.replyMenu", { question: questionLine(question.text) })}
					items={[
						...question.options.map(option => ({
							id: `option:${option}`,
							label: option,
							onSelect: () => sendComment(first, option, question.id),
						})),
						{
							id: "reply-yourself",
							label: t("bots.inspector.reply"),
							separatorBefore: true,
							onSelect: () => showBotItemInPanel(bot, first.id),
						},
					]}
					onClose={() => setMenu(null)}
					side="above"
					x={menu.x}
					y={menu.y}
				/>
			)}
		</RailFrame>
	);
}

function ChecksMark({ failed, running }: { failed: boolean; running: boolean }) {
	if (running) return <WorkingArc state="turn" />;
	if (failed) return <X aria-hidden className="omp-work-rail-icon text-(--sc-danger)" />;
	return <Check aria-hidden className="omp-work-rail-icon text-(--sc-success)" />;
}

function SessionRail({ phone, tabId }: { phone: boolean; tabId: string | null }) {
	const t = useT();
	const rpc = useTabRpc();
	const repository: Repository = useRepository(rpc);
	const phases = useTodoStore(state => state.phases);
	const todo = useMemo(() => todoRail(phases), [phases]);
	const checks = useRecentChecks();
	const jobs = useBackgroundJobs();
	const port = useMemo(() => devServers(jobs)[0], [jobs]);
	const opened = useOpenedChildren(tabId);
	const subagents = useSubagentsStore(state => {
		let count = 0;
		for (const agent of state.subagents.values()) if (LIVE_AGENT[agent.status]) count++;
		return count;
	});
	// The sessions this one opened that run or wait: the transcript's lines per child, which a phone's rail replaces.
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
		phone,
	});
	if (!active) return null;
	if (phone) {
		return (
			<RailFrame bot={undefined} phone workersOf={children > 0 ? tabId : null}>
				{branch && (
					<Part flex name="branch" phone>
						<GitBranch aria-hidden className="omp-work-rail-icon text-(--sc-text-subtle)" />
						<span className="omp-work-rail-branch font-mono">{branch}</span>
						{ahead > 0 && <span className="omp-work-rail-faint font-mono">↑{ahead}</span>}
					</Part>
				)}
				{todo && (
					<Part name="todos" phone>
						{todo.active ? <WorkingArc state="turn" /> : null}
						<b>{t("workRail.todos", { done: todo.done, total: todo.total })}</b>
					</Part>
				)}
				{diff.files > 0 && (
					<Part name="diff" phone>
						{diffText}
					</Part>
				)}
				{agents > 0 && (
					<Part name="agents" phone>
						<span>{t("workRail.agents", { count: agents })}</span>
					</Part>
				)}
			</RailFrame>
		);
	}
	return (
		<RailFrame bot={undefined} phone={false}>
			{branch && (
				<Part
					label={[branch, ahead > 0 ? t("workRail.ahead", { count: ahead }) : ""].filter(Boolean).join(" · ")}
					name="branch"
					onClick={() => openPanel("work")}
					phone={false}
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
					phone={false}
				>
					{todo.active ? (
						<WorkingArc state="turn" />
					) : (
						<Check aria-hidden className="omp-work-rail-icon text-(--sc-text-subtle)" />
					)}
					<b className="font-mono">
						{todo.done}/{todo.total}
					</b>
					{(todo.active ?? todo.next) && <span className="omp-work-rail-quiet">{todo.active ?? todo.next}</span>}
				</Part>
			)}
			{diff.files > 0 && (
				<Part
					label={t("workRail.changes", { files: diff.files, added: diff.added, removed: diff.removed })}
					name="diff"
					onClick={() => openPanel("diff")}
					phone={false}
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
					phone={false}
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
					phone={false}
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
					phone={false}
				>
					<BotIcon aria-hidden className="omp-work-rail-icon text-(--sc-text-subtle)" />
					<span className="font-mono">{agents}</span>
				</Part>
			)}
			{!todo && <span aria-hidden className="omp-work-rail-fill" />}
		</RailFrame>
	);
}

function PaneRail({ phone }: { phone: boolean }) {
	const runtimeTabId = useRuntimeTabId();
	const activeTabId = useTabsStore(state => state.activeTabId);
	const tabId = runtimeTabId ?? activeTabId;
	const bot = usePaneBot(tabId);
	return bot ? <BotRail bot={bot} phone={phone} tabId={tabId} /> : <SessionRail phone={phone} tabId={tabId} />;
}

/** The composer's first line while the side panel is closed; nothing (0 px) while it shows. */
export function WorkRail() {
	const phone = useShellMode() === "phone";
	if (usePanelHoldsWork()) return null;
	return (
		<PanelErrorBoundary>
			<PaneRail phone={phone} />
		</PanelErrorBoundary>
	);
}
