/**
 * Work board: this session's live state in four zones — Needs you (a question or approval, a plan up for review, a
 * session the agent opened that waits for an answer), Now (the turn's current step, subagents, jobs, sessions at work),
 * the plan (the goal, then the todos) and Current work (what the turn left). Everything is read from the stores and
 * bridge data the rest of the app already keeps; nothing here derives state of its own.
 *
 * It shows inside the work rail's disclosure (`WorkBoardHost`, `WorkBoardChip`: the composer's first line while the
 * side panel is closed, #48); beside an open side panel nothing of it mounts (the panel's views hold the work).
 * Empty sections collapse, and a board with no section at all takes no room.
 */

import { Bot, Check, Rocket, SquareTerminal, Target } from "lucide-react";
import { lazy, Suspense, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { SessionSpend } from "../../../../../resources/gui-bridge/model-setup-contracts";
import type { RpcGoalState, SubagentSnapshot, TodoTask } from "../../../../shared/rpc-types";
import { useBackgroundJobs } from "../../../hooks/use-background-jobs";
import { useItemTitledChildren } from "../../../hooks/use-item-links";
import { useOpenedChildren } from "../../../hooks/use-opened-children";
import { usePresence } from "../../../hooks/use-presence";
import { useSessionQuestions } from "../../../hooks/use-question-inbox";
import { useSessionSpend } from "../../../hooks/use-session-spend";
import { attentionClause } from "../../../lib/attention";
import { lazyChunk } from "../../../lib/chunk-load";
import { cx, formatDuration, formatTokens } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { actionShortcut } from "../../../lib/keymap";
import { useModelWait } from "../../../lib/model-wait";
import { useNowTick } from "../../../lib/now-tick";
import { useProjectNames, useWorktreeKindLabels } from "../../../lib/project-origin";
import { questionAttentionKind } from "../../../lib/question-inbox";
import { costKinds, costWords } from "../../../lib/spend";
import { useTabRpc } from "../../../lib/tab-rpc";
import { ensureAgentReviewSubscription, useAgentReviewStore } from "../../../stores/agent-review";
import { isAutopilotTab, isLiveAutopilot, useAutopilotStore } from "../../../stores/autopilot";
import type { ExtensionUiStore } from "../../../stores/extension-ui";
import { selectInlineQuestion, useInlineQuestionsUi } from "../../../stores/inline-questions";
import { useMessagesStore } from "../../../stores/messages";
import { useSessionStore } from "../../../stores/session";
import { sessionRuntimeStore, useRuntimeTabId } from "../../../stores/session-runtime-context";
import { useSubagentsStore } from "../../../stores/subagents";
import { useTabAwaitsAccount, useTabsStore } from "../../../stores/tabs";
import { toastError } from "../../../stores/toast";
import { selectTodoCardVisible, useTodoStore } from "../../../stores/todo";
import { type ToolEntry, useToolsStore } from "../../../stores/tools";
import { useUiStore } from "../../../stores/ui";
import { useWorkBoardStore } from "../../../stores/work-board";
import { TodoFreshnessMark, TodoReceived, TodoStaleIcon, useTodoFreshness } from "../../chat/dock/TodoFreshness";
import { formatTokenRate } from "../../chat/TurnOutputMeter";
import { useRunStores } from "../../chat/work/use-work-run";
import { resumedAgents } from "../../chat/work/work-run";
import { Kbd, ProgressBar, StatusDot, type StatusTone } from "../../common";
import { statusMeta, subagentElapsedMs, subagentPrimaryLabel } from "../../panels/subagent-graph";
import { getToolHeader } from "../../tools/index";
import { UsageStrip } from "../../usage/UsageStrip";
import { AccountLimit } from "../AccountLimit";
import { childUsageText } from "../sidebar/sidebar-family";
import { BoardRow, BoardSection, CappedRows, elapsedLabel, KindMark, SECTION_CAP, WorkTreeButton } from "./board-parts";
import { WorkBoardChip } from "./WorkBoardChip";
import { boardCounts, goalMeta, isWaitingSubagent, liveSubagents, todoBoard, workingSubagents } from "./work-board";

/** An Autopilot run's head line and sections: a lazy chunk, since only a run's tab draws them. */
const AutopilotBoardHead = lazyChunk(() =>
	import("../../autopilot/AutopilotBoard").then(module => ({ default: module.AutopilotBoardHead })),
);
const AutopilotBoardSections = lazyChunk(() =>
	import("../../autopilot/AutopilotBoard").then(module => ({ default: module.AutopilotBoardSections })),
);
/** The opened-session rows load when a session has such children: most never do (the strip loads them ahead). */
const NowChildren = lazy(() => import("./WorkBoardOpened").then(module => ({ default: module.NowChildren })));
const WaitingChildren = lazy(() => import("./WorkBoardOpened").then(module => ({ default: module.WaitingChildren })));
/** The session rows (changes, last check, dev servers, same checkout, memory): a lazy chunk, since
 * the phone's first screen (the strip) never draws them. */
const SessionSlot = lazyChunk(() => import("./WorkBoardSession").then(module => ({ default: module.SessionSlot })));
/** The metered-spend rows load when this session spent on a metered provider (most sessions run on subscriptions). */
const SessionSpendLine = lazy(() =>
	import("./SessionSpendLine").then(module => ({ default: module.SessionSpendLine })),
);

/** Whether the session spent anything on a metered provider: only then the spend rows load and show. */
function hasCharge(spend: SessionSpend | null): spend is SessionSpend {
	return spend !== null && Object.values(spend.providers).some(row => row.billing === "metered" && row.cost > 0);
}

/** A board that lists no opened session (a bot's work sheet: its Home's Workers are those sessions). */
const NO_CHILDREN: ReturnType<typeof useOpenedChildren> = {
	rows: [],
	counts: { running: 0, waiting: 0, done: 0, total: 0 },
};

/** Steps Now lists for the turn: the newest one, the live one when a call runs. */
const TURN_STEPS = 1;
/** A call's clock and the turn's come from different events of one batch: a call within this of the start is the turn's. */
const TURN_CLOCK_SLACK_MS = 500;
function stepHeader(entry: ToolEntry, t: (key: string, params?: Record<string, string | number>) => string) {
	const header = getToolHeader(entry.toolName, entry.args);
	return {
		Icon: header.icon,
		text: header.target || (header.labelKey ? t(header.labelKey, header.labelParams) : header.tool),
	};
}

/** A todo's state as the plan's bar paints and names its share; a step not done (no tone) is empty track. */
const TODO_SEGMENT: Record<TodoTask["status"], { tone?: StatusTone; label: string }> = {
	completed: { tone: "success", label: "todoPanel.status.completed" },
	in_progress: { tone: "info", label: "todoPanel.status.inProgress" },
	blocked: { tone: "warning", label: "todoPanel.status.blocked" },
	pending: { label: "todoPanel.status.pending" },
	abandoned: { label: "todoPanel.status.abandoned" },
};

/** Focus the question or approval card docked above this pane's composer. */
function focusPrompt(pane: HTMLElement): void {
	const card = pane.querySelector<HTMLElement>("[data-prompt-card]");
	if (!card) return;
	card.scrollIntoView?.({ block: "nearest" });
	(card.querySelector<HTMLElement>("input, textarea, button, [tabindex]") ?? card).focus?.();
}

/** Bring the run's todo list in the conversation into view; a list with no card there has nothing to show. */
function showTodoCard(pane: HTMLElement): void {
	const cards = pane.querySelectorAll<HTMLElement>("[data-todo-snapshot]");
	cards[cards.length - 1]?.scrollIntoView?.({ block: "center", behavior: "smooth" });
}

const GOAL_STATUS_KEY: Record<string, string> = {
	active: "modesPanel.goal.statusValue.active",
	paused: "modesPanel.goal.statusValue.paused",
	"budget-limited": "modesPanel.goal.statusValue.budgetLimited",
	complete: "modesPanel.goal.statusValue.complete",
	dropped: "modesPanel.goal.statusValue.dropped",
};

/**
 * Budget and time the goal has used: stock's `get_goal`, read again whenever the goal changes, a turn starts or ends,
 * and on each of stock's `goal_updated` frames (`frame`, a new object every frame), which follow every tool call a
 * goal turn makes: a long turn's budget moves as it runs.
 */
function useGoalDetail(objective: string | undefined, frame: unknown, turnActive: boolean) {
	const rpc = useTabRpc();
	const [detail, setDetail] = useState<RpcGoalState | null>(null);
	// biome-ignore lint/correctness/useExhaustiveDependencies: objective, each goal frame and the turn are the re-read triggers.
	useEffect(() => {
		if (objective === undefined) {
			setDetail(null);
			return;
		}
		let cancelled = false;
		void rpc
			.getGoal()
			.then(response => {
				if (!cancelled && response.success) setDetail(response.data as RpcGoalState);
			})
			.catch(() => {});
		return () => {
			cancelled = true;
		};
	}, [rpc, objective, frame, turnActive]);
	return detail;
}

/** The turn's newest calls, live and finished, oldest first. */
function useTurnSteps(active: boolean, startedAt: number | null): ToolEntry[] {
	const { tools } = useRunStores();
	const live = useToolsStore(state => state.liveTools);
	const finishedVersion = useToolsStore(state => state.finishedVersion);
	// biome-ignore lint/correctness/useExhaustiveDependencies: finishedVersion marks the finished map changing in place.
	return useMemo(() => {
		if (!active || startedAt === null) return [];
		const all = [...tools.getState().finishedTools.values(), ...live.values()];
		return all
			.filter(entry => entry.startTime >= startedAt - TURN_CLOCK_SLACK_MS && entry.status !== "aborted")
			.sort((a, b) => a.startTime - b.startTime)
			.slice(-TURN_STEPS);
	}, [active, startedAt, tools, live, finishedVersion]);
}

function AgentRow({
	agent,
	now,
	onOpen,
	exiting,
	resuming,
}: {
	agent: SubagentSnapshot;
	now: number;
	onOpen: () => void;
	exiting: boolean;
	/** A restart's restore revived it and it has not reported back yet (its first request can take minutes). */
	resuming: boolean;
}) {
	const t = useT();
	const label = subagentPrimaryLabel(agent, 48);
	const status = t(statusMeta(agent.status).labelKey);
	const waiting = isWaitingSubagent(agent.status);
	const elapsed = subagentElapsedMs(agent, now);
	const progress = agent.progress;
	const step =
		progress?.currentToolIntent ??
		progress?.lastIntent ??
		progress?.currentTool ??
		(resuming ? t("chat.work.resuming") : status);
	const tokens = progress?.tokens ?? 0;
	const billing = useSessionSpend()?.billing;
	const costLine = costWords(t, costKinds({ model: progress?.resolvedModel, cost: progress?.cost }, billing));
	// One line: what it is and how long it has run. What it does now, its tokens, model and cost are its tooltip.
	return (
		<BoardRow
			exiting={exiting}
			data={{ "data-board-agent": agent.id, "data-status": agent.status }}
			flipKey={`agent:${agent.id}`}
			label={label}
			lead={waiting ? <KindMark icon={Bot} tone="muted" /> : <KindMark icon={Bot} tone="info" />}
			meta={elapsed === null ? undefined : elapsedLabel(elapsed)}
			onClick={onOpen}
			title={[
				label,
				waiting ? status : step,
				tokens > 0 ? t("workBoard.tokens", { tokens: formatTokens(tokens) }) : null,
				childUsageText(progress?.resolvedModel, progress?.modelRole),
				costLine,
			]
				.filter(Boolean)
				.join("\n")}
		/>
	);
}

function goalNote(
	status: string | undefined,
	t: (key: string, params?: Record<string, string | number>) => string,
): string {
	const key = status ? GOAL_STATUS_KEY[status] : undefined;
	return key ? t(key) : (status ?? "");
}

/**
 * The meters line: the subscription accounts' windows and each metered provider's charge of this session, side by
 * side where they fit. The board's head draws it, and a phone's work sheet as its first line (`sheet`,
 * WorkRailSheet.tsx), where the accounts are the sidebar footer's usage line (`UsageStrip sidebar`, #242); with
 * nothing to show the board's line takes no room.
 */
export function BoardMeters({ sheet = false }: { sheet?: boolean }) {
	const spend = useSessionSpend();
	// A run's head carries each metered provider's charge in its totals' tooltip, so the spend line gives way.
	const runTotals = useAutopilotStore(state => isAutopilotTab(state) && state.status.totals !== undefined);
	return (
		<div
			className={sheet ? "omp-work-board-meters omp-work-sheet-meters" : "omp-work-board-meters"}
			data-work-sheet-meters={sheet ? "" : undefined}
		>
			{/* The phone's work sheet reads the accounts as the sidebar's footer does (#242): one line, a tap opens the panel. */}
			{sheet ? (
				<div className="w-full min-w-0" data-work-sheet-usage="">
					<UsageStrip sidebar />
				</div>
			) : (
				<AccountLimit />
			)}
			{!runTotals && hasCharge(spend) ? (
				<Suspense fallback={null}>
					<SessionSpendLine spend={spend} />
				</Suspense>
			) : null}
		</div>
	);
}

/**
 * Which view a phone's work sheet draws beside the board (#121: one sheet, each fact once). The board then leaves out
 * its head (the sheet's first line is the meters) and what that view lists:
 * - `bot` (the bot's Home): the bot's item questions (Home's Needs you) and the sessions it opened (Home's Workers).
 * - `session` (the Work view): the todos and Current work (the view's Todos, Changes, Checks and Running).
 */
export type BoardSheet = "bot" | "session";

/**
 * The board inside the work rail's disclosure (WorkBoardChip): it takes no margin of the pane; the rail already hides
 * the dock cards that say the same (`data-work-rail`). On a phone it is part of the rail's sheet (`sheet`).
 */
export function WorkBoard({ pane, sheet }: { pane: HTMLElement; sheet?: BoardSheet }) {
	const t = useT();
	const runtimeTabId = useRuntimeTabId();
	const activeTabId = useTabsStore(state => state.activeTabId);
	const tabId = runtimeTabId ?? activeTabId;
	const awaitsAccount = useTabAwaitsAccount(tabId);
	useEffect(() => {
		ensureAgentReviewSubscription();
		if (tabId && !awaitsAccount) void useAgentReviewStore.getState().refresh(tabId);
	}, [tabId, awaitsAccount]);
	const boardCwd = useSessionStore(state => state.cwd);
	const boardProject = useProjectNames(useMemo(() => (boardCwd ? [boardCwd] : []), [boardCwd]));
	// Only a linked worktree gets a line: `acme-web · Parallel work` instead of its folder name; a run `acme-web` and its rocket.
	const projectLine = boardCwd ? boardProject(boardCwd) : null;
	const kindLabels = useWorktreeKindLabels();

	const turnActive = useTodoStore(state => state.turnActive);
	const turnStartedAt = useTodoStore(state => state.turnStartedAt);
	const retryInfo = useSessionStore(state => state.retryInfo);
	const compacting = useSessionStore(state => state.compactionInfo !== null);
	const awaitingModel = useSessionStore(state => state.awaitingModelSince !== null);
	// The main loop's request unanswered for a while: the row says that wait, not "Working…" or the last step.
	const modelWait = useModelWait();
	const steps = useTurnSteps(turnActive, turnStartedAt);

	const subagents = useSubagentsStore(state => state.subagents);
	const agents = useMemo(() => liveSubagents(subagents), [subagents]);
	const jobs = useBackgroundJobs();
	const everyChild = useOpenedChildren(tabId);
	// Beside a bot's Home, its Workers are these sessions: the board lists none of them a second time.
	const opened = sheet === "bot" ? NO_CHILDREN : everyChild;
	// A child a bot item names reads by that item (#71).
	const openedRows = useItemTitledChildren(tabId, opened.rows);
	const delegation = useAgentReviewStore(state => (tabId ? state.delegation[tabId] : undefined));

	const phases = useTodoStore(state => state.phases);
	const planVisible = useTodoStore(selectTodoCardVisible);
	// Beside the Work view, its Todos section is the list.
	const plan = useMemo(
		() => (planVisible && sheet !== "session" ? todoBoard(phases) : null),
		[phases, planVisible, sheet],
	);
	const listFreshness = useTodoFreshness();
	const freshness = plan ? listFreshness : null;

	const goal = useSessionStore(state => (sheet === "session" ? null : state.goal));
	const goalState = useSessionStore(state => state.goalState);
	const goalStatus = goalState?.status;
	const goalDetail = useGoalDetail(goal?.objective, goalState, turnActive);
	// An Autopilot tab's board is the run's home: its head names the run, its first sections are the run's.
	const autopilotTab = useAutopilotStore(isAutopilotTab);
	const autopilotRunning = useAutopilotStore(state => isLiveAutopilot(state) && state.status.state === "running");
	const everyQuestion = useSessionQuestions(tabId);
	// Beside a bot's Home, its Needs you holds the items' questions with their replies.
	const questions = useMemo(
		() => (sheet === "bot" ? everyQuestion.filter(row => row.source !== "item") : everyQuestion),
		[everyQuestion, sheet],
	);

	const lastTurn = useTodoStore(state => state.lastTurn);
	const running = agents.length + jobs.length + opened.counts.running;
	const now = useNowTick(turnActive || running > 0);
	const presentedAgents = usePresence(agents, agent => agent.id);
	const presentedJobs = usePresence(jobs, job => job.id);
	const rate = useMessagesStore(state => state.turnMeter.rate);
	const turnLive = useMessagesStore(state => state.turnMeter.startedAt != null && state.turnMeter.endedAt == null);
	const committed = useMessagesStore(state => state.messages);
	const resumed = useMemo(() => resumedAgents(committed), [committed]);

	const hydrate = useWorkBoardStore(state => state.hydrate);
	useEffect(() => {
		void hydrate();
	}, [hydrate]);

	const asks = questions.map(questionAttentionKind);
	// Beside the Work view, what the turn left is that view's Changes and Checks.
	const showsCurrent = sheet !== "session";
	const showsLast = showsCurrent && !turnActive && lastTurn !== null;
	const present =
		turnActive ||
		autopilotTab ||
		asks.length > 0 ||
		running > 0 ||
		presentedAgents.length + presentedJobs.length > 0 ||
		plan !== null ||
		goal !== null ||
		showsLast ||
		opened.rows.length > 0;
	if (!present) return null;

	// The head, the Needs you section and its live region read these (the strip's label reads the same), so a figure is
	// never stated twice with two values.
	const counts = boardCounts({
		asks,
		childrenWaiting: opened.counts.waiting,
		childrenRunning: opened.counts.running,
		agents: agents.length,
		agentsWorking: workingSubagents(agents).length,
		jobs: jobs.length,
		turnWorking: turnActive || autopilotRunning,
	});
	const needsText = counts.attention ? attentionClause(counts.attention, t) : "";
	const turnState = retryInfo
		? t("chat.retry.inflight", { attempt: retryInfo.attempt, maxAttempts: retryInfo.maxAttempts })
		: compacting
			? t("workBoard.step.compacting")
			: (modelWait ??
				(awaitingModel && steps.length === 0
					? t("workBoard.step.waiting")
					: steps.length === 0
						? t("workBoard.step.working")
						: null));
	const startedAt = turnStartedAt;
	const clock = (from: number | null) => (from === null ? "" : elapsedLabel(Math.max(0, now - from)));
	// The turn's paced token rate, the one the per-message meter shows; not shown between turns.
	const speed = turnLive && rate != null && rate > 0 ? t("chat.meter.rate", { rate: formatTokenRate(rate) }) : "";
	const jumpKey = actionShortcut("board.focus");

	// Each row's tag is the same kind `sessionAttention` names on the head, so an approval never reads as a question.
	const askItems = questions.map(row => {
		const sessionAsk = "session" in row;
		const id = sessionAsk ? row.requestId : row.source === "item" ? row.item.id : undefined;
		const label = row.source === "access" ? row.title : row.detail || row.title;
		return {
			id: id ?? row.key,
			key: row.key,
			label,
			kind: questionAttentionKind(row) === "approval" ? "approval" : "ask",
			open: function open() {
				// A bot item's question opens in the side panel beside this chat, on the item (its question and reply
				// box); the board never draws it over the composer.
				if (row.source === "item")
					return void import("../../bots/items/item-place")
						.then(place => place.showBotItemInPanel({ id: row.item.bot, device: row.device }, row.item.id))
						.catch(error =>
							toastError({
								title: `${t("inbox.openFailed")}: ${row.title}`,
								error,
								durationMs: Infinity,
								action: { label: t("common.retry"), run: open },
							}),
						);
				if (!sessionAsk) {
					const inline = useInlineQuestionsUi.getState();
					if (tabId && !inline.chunkFailed && !inline.loadFailedByTab[tabId]) {
						selectInlineQuestion(tabId, row.key, true);
						requestAnimationFrame(() => focusPrompt(pane));
						return;
					}
					return void import("../../../lib/question-inbox-view")
						.then(view => view.openInboxRow(row))
						.catch(error =>
							toastError({
								title: `${t("inbox.openFailed")}: ${row.title}`,
								error,
								durationMs: Infinity,
								action: { label: t("common.retry"), run: open },
							}),
						);
				}
				const store = sessionRuntimeStore<ExtensionUiStore>(tabId, "extensionUi");
				if (row.requestId && store && store.getState().selectedRequestId !== row.requestId) {
					store.setState({ selectedRequestId: row.requestId });
					requestAnimationFrame(() => focusPrompt(pane));
				} else focusPrompt(pane);
			},
		};
	});
	const waitingChildren = openedRows.filter(row => row.status === "waiting");
	const nowChildren = openedRows.filter(row => row.status !== "waiting");
	// The presented lists, not the live ones: the last row of a finished agent or job fades out inside its section.
	const runsNow = turnActive || presentedAgents.length + presentedJobs.length > 0 || opened.counts.running > 0;
	const showsNow = runsNow || nowChildren.length > 0;
	// What the sessions this one opened lead to (the Work tree sheet) sits in the head of the section that lists them.
	const workTree = opened.rows.length === 0 ? null : showsNow ? "now" : "needs";
	const showsGoal = goal !== null && !autopilotTab;
	const lastStep = steps.at(-1);
	const nowLead = turnActive
		? (turnState ?? (lastStep ? lastStep.intent?.trim() || stepHeader(lastStep, t).text : ""))
		: presentedAgents[0]
			? subagentPrimaryLabel(presentedAgents[0].item, 48)
			: (presentedJobs[0]?.item.label ??
				(nowChildren[0] ? nowChildren[0].title || t("workBoard.review.untitled") : ""));
	const nowFigure = counts.running + counts.childrenRunning;
	const planLead =
		freshness?.summary ??
		plan?.active ??
		plan?.rows[0]?.content ??
		(showsGoal && goal
			? goal.objective?.trim() || t("input.goal.label")
			: t("workBoard.doneFolded", { count: plan?.done ?? 0 }));
	// A finished plan with no goal leads with its "N done": that is its figure already.
	const planFigure = plan && (plan.rows.length > 0 || showsGoal) ? `${plan.done}/${plan.total}` : undefined;

	return (
		<aside
			aria-label={t("workBoard.label")}
			className="omp-work-board"
			data-board-sheet={sheet}
			data-work-board-panel
		>
			{/* One line naming the board (the pulse beside it), the project of a
			   linked worktree, then one line of meters: the subscription accounts' windows and a metered provider's
			   charge side by side where they fit (each item's details are its tooltip). The strip names itself above.
			   In a phone's sheet only a run's own head is left: the sheet's first line is the meters. */}
			{(!sheet || autopilotTab) && (
				<header className="omp-work-board-head" data-board-head>
					{!sheet && <span aria-hidden className="omp-work-board-pulse" data-state={counts.pulse} />}
					<h2 className="omp-work-board-name" data-board-name>
						{autopilotTab ? (
							// A run's board is named by its rocket (the user's call, 23 Oct 2026); the word is for screen readers.
							<>
								<Rocket aria-hidden className="inline size-(--sc-icon-sm) align-[-0.125em]" />
								<span className="sr-only">{t("autopilot.name")}</span>
							</>
						) : (
							t("workBoard.label")
						)}
					</h2>
					{autopilotTab ? (
						<Suspense fallback={null}>
							<AutopilotBoardHead />
						</Suspense>
					) : null}
					{projectLine?.worktree && !sheet ? (
						<span className="omp-work-board-project" data-board-project title={projectLine.tooltip}>
							{projectLine.worktree.worktree?.kind === "autopilot" ? (
								// A run is its project and the rocket, as in the title bar; the word is for screen readers.
								<>
									{projectLine.worktree.project}
									<Rocket aria-hidden className="ms-1 inline size-(--sc-icon-sm) align-[-0.125em]" />
									<span className="sr-only"> · {kindLabels.autopilot}</span>
								</>
							) : (
								projectLine.name
							)}
						</span>
					) : null}
					{!sheet && <BoardMeters />}
				</header>
			)}

			{counts.needs > 0 && (
				<BoardSection
					action={workTree === "needs" ? <WorkTreeButton /> : null}
					aside={jumpKey ? <Kbd shortcut={jumpKey} /> : null}
					// The strip panel's head draws no clause, so the section says how many.
					count={counts.needs}
					live={needsText}
					id="needs"
					title={t("workBoard.needs")}
					tone="attention"
				>
					<CappedRows cap={SECTION_CAP.asks} items={askItems}>
						{item => (
							<BoardRow
								data={{ "data-board-waiting": item.id }}
								flipKey={item.key}
								key={item.key}
								label={item.label}
								lead={<StatusDot decorative tone="attention" />}
								onClick={item.open}
								tag={{ word: t(`workBoard.kind.${item.kind}`), tone: "attention" }}
								title={item.label}
							/>
						)}
					</CappedRows>
					{waitingChildren.length > 0 && (
						<Suspense fallback={null}>
							<WaitingChildren
								now={now}
								rows={waitingChildren}
								tag={{ word: t("workBoard.kind.child"), tone: "attention" }}
							/>
						</Suspense>
					)}
				</BoardSection>
			)}

			{autopilotTab && (
				<Suspense fallback={null}>
					<AutopilotBoardSections />
				</Suspense>
			)}
			{showsNow && (
				<BoardSection
					action={workTree === "now" ? <WorkTreeButton /> : null}
					aside={turnActive ? [clock(startedAt), speed].filter(Boolean).join(" · ") : undefined}
					id="now"
					summary={{ lead: nowLead, count: nowFigure > 0 ? nowFigure : undefined }}
					title={runsNow ? t("workBoard.now") : t("workBoard.opened")}
				>
					{turnActive &&
						(turnState ? (
							<BoardRow
								data={{ "data-board-turn": "" }}
								flipKey="turn"
								label={turnState}
								lead={<StatusDot decorative tone="info" />}
								title={turnState}
							/>
						) : (
							steps.map((entry, index) => {
								const { Icon, text } = stepHeader(entry, t);
								const live = entry.status === "pending" || entry.status === "running";
								const last = index === steps.length - 1;
								return (
									<BoardRow
										data={{ "data-board-step": entry.status, ...(last ? { "data-board-turn": "" } : {}) }}
										flipKey={`step:${entry.startTime}:${index}`}
										key={`${entry.startTime}:${index}`}
										label={entry.intent?.trim() && last ? entry.intent : text}
										lead={
											<Icon
												aria-hidden
												className={cx(
													"size-(--sc-icon-sm)",
													live ? "text-(--sc-info)" : "text-(--sc-text-subtle)",
												)}
											/>
										}
										meta={
											live
												? clock(entry.startTime)
												: formatDuration(Math.max(0, (entry.endTime ?? entry.startTime) - entry.startTime))
										}
										title={text}
									/>
								);
							})
						))}
					{delegation && delegation.live > 0 && (
						<BoardRow
							data={{ "data-board-delegation": `${delegation.depth}:${delegation.deepest}:${delegation.live}` }}
							flipKey="delegation"
							label={t("workBoard.delegation", {
								depth: delegation.depth,
								deepest: delegation.deepest,
								live: delegation.live,
							})}
							lead={<StatusDot decorative tone="info" />}
							title={t("workBoard.delegation.title")}
						/>
					)}
					<CappedRows
						cap={SECTION_CAP.running}
						items={[
							...presentedAgents.map(entry => ({ ...entry, kind: "agent" as const })),
							...presentedJobs.map(entry => ({ ...entry, kind: "job" as const })),
						]}
					>
						{entry =>
							entry.kind === "agent" ? (
								<AgentRow
									agent={entry.item}
									exiting={entry.exiting}
									key={entry.item.id}
									now={now}
									onOpen={() =>
										tabId && useUiStore.getState().openSubagentPanel({ tabId, agentId: entry.item.id })
									}
									resuming={resumed.has(entry.item.id)}
								/>
							) : (
								<BoardRow
									data={{ "data-board-job": entry.item.id }}
									flipKey={`job:${entry.item.id}`}
									exiting={entry.exiting}
									key={entry.item.id}
									label={entry.item.label}
									lead={<KindMark icon={SquareTerminal} tone="info" />}
									meta={clock(entry.item.startTime)}
									onClick={() => useUiStore.getState().openJobs()}
									title={`${entry.item.label}\n${t(`jobs.type.${entry.item.type}`)}`}
								/>
							)
						}
					</CappedRows>
					{nowChildren.length > 0 && (
						<Suspense fallback={null}>
							<NowChildren now={now} rows={nowChildren} />
						</Suspense>
					)}
				</BoardSection>
			)}

			{(plan || showsGoal) && (
				<BoardSection
					aside={freshness ? <TodoFreshnessMark form="figure" freshness={freshness} /> : undefined}
					id="plan"
					summary={{ lead: planLead, count: planFigure }}
					mid={
						plan ? (
							<span className="omp-work-board-progress">
								<ProgressBar
									ariaLabel={t("workBoard.planProgress", { done: plan.done, total: plan.total })}
									className="min-w-6 flex-1"
									height={4}
									segments={plan.segments.map(status => {
										const { tone, label } = TODO_SEGMENT[status];
										return tone ? { value: 1, label: t(label), tone } : { value: 1, label: t(label) };
									})}
									value={plan.total > 0 ? plan.done / plan.total : 0}
								/>
								<span aria-hidden>
									{plan.done}/{plan.total}
								</span>
							</span>
						) : undefined
					}
					title={t(plan ? (showsGoal ? "workBoard.goalAndTodos" : "dock.todo") : "workBoard.goal")}
				>
					{showsGoal && goal && (
						<BoardRow
							data={{ "data-board-goal": goalStatus ?? "" }}
							flipKey="goal"
							label={goal.objective?.trim() || t("input.goal.label")}
							lead={
								<KindMark
									icon={Target}
									tone={goalStatus === "complete" ? "success" : goalStatus === "active" ? "info" : "warning"}
								/>
							}
							meta={goalMeta(goalDetail) ?? goalNote(goalStatus, t)}
							onClick={() => useUiStore.getState().openModes("goal")}
							title={[
								goal.objective,
								goalNote(goalStatus, t),
								goalDetail?.tokenBudget
									? `${t("workBoard.goalBudgetLabel")}: ${t("workBoard.goalBudget", {
											used: formatTokens(goalDetail.tokensUsed ?? 0),
											budget: formatTokens(goalDetail.tokenBudget),
										})}`
									: null,
								goalDetail?.timeLimitSeconds
									? `${t("workBoard.goalTimeLabel")}: ${t("workBoard.goalTime", {
											used: formatDuration((goalDetail.timeUsedSeconds ?? 0) * 1000),
											limit: formatDuration(goalDetail.timeLimitSeconds * 1000),
										})}`
									: null,
							]
								.filter(Boolean)
								.join("\n")}
						/>
					)}
					{/* The instructions the agent worked past say why themselves: their lines stand for the reason's row. */}
					{freshness?.reason && freshness.receivedCount === 0 && (
						<BoardRow
							data={{ "data-board-todo-stale": freshness.stale ?? "" }}
							flipKey="plan-stale"
							label={freshness.reason}
							lead={<KindMark icon={TodoStaleIcon} tone="warning" />}
							title={freshness.title}
						/>
					)}
					<TodoReceived freshness={freshness} />
					{plan?.rows.map((row, index) => (
						<BoardRow
							data={{ "data-todo-status": row.status }}
							flipKey={`plan:${index}:${row.content}`}
							key={`${index}:${row.content}`}
							label={
								<span
									className={cx(
										row.status === "completed" && "text-(--sc-text-subtle) line-through",
										row.status === "in_progress" && "font-medium text-(--sc-text)",
									)}
								>
									{row.content}
								</span>
							}
							lead={
								row.status === "completed" ? (
									<Check aria-hidden className="size-(--sc-icon-sm) text-(--sc-success)" />
								) : row.status === "in_progress" ? (
									<StatusDot decorative tone="info" />
								) : row.status === "blocked" ? (
									<StatusDot decorative tone="warning" />
								) : (
									<StatusDot decorative ring tone="neutral" />
								)
							}
							onClick={() => showTodoCard(pane)}
							title={row.content}
						/>
					))}
					{plan && plan.hidden > 0 && (
						<li className="omp-work-board-more">{t("workBoard.moreTodos", { count: plan.hidden })}</li>
					)}
					{plan && plan.done > 0 && (
						<BoardRow
							data={{ "data-board-done-folded": "" }}
							flipKey="plan-done"
							label={
								<span className="text-(--sc-text-subtle)">
									{t("workBoard.doneFolded", { count: plan.done })}
								</span>
							}
							lead={<Check aria-hidden className="size-(--sc-icon-sm) text-(--sc-success)" />}
						/>
					)}
				</BoardSection>
			)}
			{showsCurrent && (
				<Suspense fallback={null}>
					<SessionSlot
						aside={showsLast && lastTurn ? formatDuration(lastTurn.end - lastTurn.start) : undefined}
						turn={turnActive && startedAt !== null ? { start: startedAt, end: null } : lastTurn}
					/>
				</Suspense>
			)}
		</aside>
	);
}

/**
/**
 * The reveal this pane has still to show (`revealWorkBoard`: the composer chip's or the dock's "show the run"), as a
 * figure that moves once per reveal meant for this pane's tab; 0 before any. The store closes the side panel for a
 * reveal, so one this mount has not shown yet (`shown`) is taken when it mounts.
 */
export function useBoardReveal(): number {
	const reveal = useUiStore(state => state.workBoardReveal);
	const runtimeTabId = useRuntimeTabId();
	const activeTabId = useTabsStore(state => state.activeTabId);
	const tabId = runtimeTabId ?? activeTabId;
	const [shown, setShown] = useState(0);
	const seenReveal = useRef(reveal && !reveal.shown ? 0 : (reveal?.seq ?? 0));
	useEffect(() => {
		if (!reveal || reveal.seq === seenReveal.current) return;
		seenReveal.current = reveal.seq;
		if (reveal.tabId !== null && reveal.tabId !== tabId) return;
		setShown(reveal.seq);
		if (!reveal.shown) useUiStore.setState({ workBoardReveal: { ...reveal, shown: true } });
	}, [reveal, tabId]);
	return shown;
}

/**
 * Mount point at the end of a session pane's work rail (the composer's first line while the side panel is closed,
 * `WorkRail`, #48): the board's disclosure, which expands into the board. Beside an open side panel nothing mounts
 * (the panel's views hold the session's work: one fact, one place), and a phone's rail mounts none: its one line opens
 * the sheet that holds the board (#121). A reveal for this pane's tab opens the run's zone.
 */
export function WorkBoardHost() {
	const stripReveal = useBoardReveal();
	const slot = useRef<HTMLSpanElement>(null);
	const [pane, setPane] = useState<HTMLElement | null>(null);
	useLayoutEffect(() => {
		setPane(slot.current?.closest<HTMLElement>(".omp-session-pane") ?? null);
	}, []);
	return (
		<>
			<span hidden ref={slot} />
			{pane && (
				<WorkBoardChip reveal={stripReveal}>
					<WorkBoard pane={pane} />
				</WorkBoardChip>
			)}
		</>
	);
}
