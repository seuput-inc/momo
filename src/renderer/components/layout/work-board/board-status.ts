import { useEffect, useMemo } from "react";
import { useBackgroundJobs } from "../../../hooks/use-background-jobs";
import { useOpenedChildren } from "../../../hooks/use-opened-children";
import { useSessionQuestions } from "../../../hooks/use-question-inbox";
import { attentionClause } from "../../../lib/attention";
import { useT } from "../../../lib/i18n";
import { useModelWait } from "../../../lib/model-wait";
import { questionAttentionKind } from "../../../lib/question-inbox";
import { useReviewOnMount } from "../../../stores/agent-review";
import { useRuntimeTabId } from "../../../stores/session-runtime-context";
import { useSubagentsStore } from "../../../stores/subagents";
import { useTabsStore } from "../../../stores/tabs";
import { selectTodoCardVisible, useTodoStore } from "../../../stores/todo";
import { useTodoFreshness } from "../../chat/dock/TodoFreshness";
import { boardCounts, liveSubagents, todoBoard, workingSubagents } from "./work-board";

/** What the board's disclosure says while collapsed: the one line a screen reader hears and its pulse. */
interface BoardStatus {
	/** Null while the board has nothing to say (no question, plan or running work). */
	label: string | null;
	/** The label as announced: a plan with how fresh its list is. */
	spoken: string | null;
	state: "waiting" | "working" | "idle";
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
	useReviewOnMount(runtimeTabId ?? activeTabId);
	const hasOpened = opened.rows.length > 0;
	// The board's rows of those sessions are a lazy chunk: loaded before the panel opens, so a tap on Now's line shows
	// them with the zone instead of a frame after it.
	useEffect(() => {
		if (hasOpened) void import("./WorkBoardOpened").catch(() => {});
	}, [hasOpened]);
	const questions = useSessionQuestions(runtimeTabId ?? activeTabId);
	const counts = boardCounts({
		asks: questions.map(questionAttentionKind),
		childrenWaiting: opened.counts.waiting,
		childrenRunning: opened.counts.running,
		agents: agents.length,
		agentsWorking: workingSubagents(agents).length,
		jobs: jobs.length,
		turnWorking: turnActive,
	});
	const running = counts.running + counts.childrenRunning;
	const baseLabel = counts.attention
		? attentionClause(counts.attention, t)
		: plan
			? t("workBoard.planProgress", { done: plan.done, total: plan.total })
			: turnActive
				? // A request the model has not answered for a while is said as that wait, not "Working…".
					(modelWait ?? t("workBoard.step.working"))
				: running > 0
					? `${t("workBoard.running")} · ${running}`
					: null;
	const spoken =
		baseLabel === null ? null : plan && freshness?.summary ? `${baseLabel} · ${freshness.summary}` : baseLabel;
	return { label: baseLabel, spoken, state: counts.pulse };
}
