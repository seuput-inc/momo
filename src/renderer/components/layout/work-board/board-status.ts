import { useEffect, useMemo } from "react";
import { useBackgroundJobs } from "../../../hooks/use-background-jobs";
import { useOpenedChildren } from "../../../hooks/use-opened-children";
import { useSessionQuestions } from "../../../hooks/use-question-inbox";
import { attentionClause } from "../../../lib/attention";
import { useT } from "../../../lib/i18n";
import { useModelWait } from "../../../lib/model-wait";
import { questionAttentionKind } from "../../../lib/question-inbox";
import { ensureAgentReviewSubscription, useAgentReviewStore } from "../../../stores/agent-review";
import { isAutopilotTab, isLiveAutopilot, useAutopilotStore } from "../../../stores/autopilot";
import { useRuntimeTabId } from "../../../stores/session-runtime-context";
import { useSubagentsStore } from "../../../stores/subagents";
import { useTabAwaitsAccount, useTabsStore } from "../../../stores/tabs";
import { selectTodoCardVisible, useTodoStore } from "../../../stores/todo";
import { useAutopilotStateText } from "../../autopilot/use-autopilot-state-text";
import { useTodoFreshness } from "../../chat/dock/TodoFreshness";
import { boardCounts, liveSubagents, todoBoard, workingSubagents } from "./work-board";

/** What the board's disclosure says while collapsed: the one line a screen reader hears, its pulse and a run's mark. */
export interface BoardStatus {
	/** Null while the board has nothing to say (no question, run, plan or running work). */
	label: string | null;
	/** The label as announced: a run's own words, or a plan with how fresh its list is. */
	spoken: string | null;
	state: "waiting" | "working" | "idle";
	/** An Autopilot run with no question waiting: its rocket stands for it. */
	run: boolean;
}

/**
 * The collapsed board in a word, for whatever opens it: the rail's chevron (`WorkBoardChip`) and a phone's one rail
 * line, whose sheet holds the board (WorkRail.tsx, #121). It also asks for the sessions this one opened, since the
 * board that would ask mounts only once opened.
 */
export function useBoardStatus(): BoardStatus {
	const t = useT();
	const turnActive = useTodoStore(state => state.turnActive);
	const modelWait = useModelWait();
	const phases = useTodoStore(state => state.phases);
	const planVisible = useTodoStore(selectTodoCardVisible);
	const plan = useMemo(() => (planVisible ? todoBoard(phases) : null), [phases, planVisible]);
	const freshness = useTodoFreshness();
	const subagents = useSubagentsStore(state => state.subagents);
	const agents = useMemo(() => liveSubagents(subagents), [subagents]);
	const jobs = useBackgroundJobs();
	const runtimeTabId = useRuntimeTabId();
	const activeTabId = useTabsStore(state => state.activeTabId);
	const opened = useOpenedChildren(runtimeTabId ?? activeTabId);
	const awaitsAccount = useTabAwaitsAccount(runtimeTabId ?? activeTabId);
	// The board asks for the opened sessions when it mounts; the chevron mounts it only when expanded, so it asks
	// itself (a phone viewing a desktop's session knows the children only from this list).
	useEffect(() => {
		const tabId = runtimeTabId ?? activeTabId;
		ensureAgentReviewSubscription();
		if (tabId && !awaitsAccount) void useAgentReviewStore.getState().refresh(tabId);
	}, [runtimeTabId, activeTabId, awaitsAccount]);
	const hasOpened = opened.rows.length > 0;
	// The board's rows of those sessions are a lazy chunk: loaded before the panel opens, so a tap on Now's line shows
	// them with the zone instead of a frame after it.
	useEffect(() => {
		if (hasOpened) void import("./WorkBoardOpened").catch(() => {});
	}, [hasOpened]);
	const questions = useSessionQuestions(runtimeTabId ?? activeTabId);
	// A run's own words (cycle and area, a pause reason, a quota wait, its end): in an Autopilot tab the board is where
	// the run is reached.
	const runText = useAutopilotStateText();
	const ended = useAutopilotStore(state => isAutopilotTab(state) && state.status.state === "ended");
	const autopilotState = runText ?? (ended ? t("autopilot.state.ended") : null);
	const autopilotRunning = useAutopilotStore(state => isLiveAutopilot(state) && state.status.state === "running");
	const counts = boardCounts({
		asks: questions.map(questionAttentionKind),
		childrenWaiting: opened.counts.waiting,
		childrenRunning: opened.counts.running,
		agents: agents.length,
		agentsWorking: workingSubagents(agents).length,
		jobs: jobs.length,
		turnWorking: turnActive || autopilotRunning,
	});
	const running = counts.running + counts.childrenRunning;
	const baseLabel = counts.attention
		? attentionClause(counts.attention, t)
		: autopilotState
			? `${t("autopilot.name")} · ${autopilotState}`
			: plan
				? t("workBoard.planProgress", { done: plan.done, total: plan.total })
				: turnActive
					? // A request the model has not answered for a while is said as that wait, not "Working…".
						(modelWait ?? t("workBoard.step.working"))
					: running > 0
						? `${t("workBoard.running")} · ${running}`
						: null;
	const spoken =
		baseLabel === null
			? null
			: autopilotState && counts.needs === 0
				? `${t("autopilot.name")} · ${autopilotState}`
				: plan && freshness?.summary
					? `${baseLabel} · ${freshness.summary}`
					: baseLabel;
	return { label: baseLabel, spoken, state: counts.pulse, run: autopilotState !== null && counts.needs === 0 };
}
