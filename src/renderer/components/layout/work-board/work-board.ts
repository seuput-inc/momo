/**
 * Rules of the work board (`WorkBoard.tsx`): how its rows are chosen. Pure, so the sections are tested without a
 * DOM.
 */

import type { RpcGoalState, SubagentSnapshot, TodoTask } from "../../../../shared/rpc-types";
import { type AskKind, type Attention, sessionAttention } from "../../../lib/attention";
import { formatDuration } from "../../../lib/format";
import type { UiTodoPhase } from "../../../stores/todo";
import { buildDockModel } from "../../chat/dock/dock-summary";
import { isLiveSubagentStatus } from "../../panels/subagent-graph";

/**
 * The goal row's one figure: the larger share of its token budget or time limit used ("62%"), else the time it has
 * run; the budget and time in words are the row's tooltip.
 */
export function goalMeta(detail: RpcGoalState | null): string | undefined {
	if (!detail) return undefined;
	const shares = [
		detail.tokenBudget ? (detail.tokensUsed ?? 0) / detail.tokenBudget : null,
		detail.timeLimitSeconds ? (detail.timeUsedSeconds ?? 0) / detail.timeLimitSeconds : null,
	].filter((share): share is number => share !== null);
	if (shares.length > 0) return `${Math.round(Math.min(1, Math.max(...shares)) * 100)}%`;
	return (detail.timeUsedSeconds ?? 0) > 0 ? formatDuration((detail.timeUsedSeconds ?? 0) * 1000) : undefined;
}

export interface TodoBoardRow {
	content: string;
	status: TodoTask["status"];
}

export interface TodoBoard {
	/** Completed tasks: all of them fold into the one "n done" row, wherever they sit in the plan. */
	done: number;
	total: number;
	/** The first in-progress task, else null. */
	active: string | null;
	rows: TodoBoardRow[];
	/** Tasks after the last shown row. */
	hidden: number;
	/** Every counted task's status in order, for the progress bar. */
	segments: TodoTask["status"][];
}

/** Rows the plan section lists before it folds the rest into a count. */
export const TODO_BOARD_ROWS = 5;

/** Cap the dock's ordered plan, not the stored plan: the active task can be in its last phase. */
export function todoBoard(phases: readonly UiTodoPhase[]): TodoBoard | null {
	const plan = buildDockModel(phases);
	if (!plan.total) return null;
	const rows: TodoBoardRow[] = [];
	for (const phase of plan.phases) {
		rows.push(...phase.tasks.slice(0, TODO_BOARD_ROWS - rows.length));
		if (rows.length === TODO_BOARD_ROWS) break;
	}
	return {
		done: plan.done,
		total: plan.total,
		active: plan.active?.content ?? null,
		rows,
		hidden: plan.total - plan.done - rows.length,
		segments: phases.flatMap(phase => phase.tasks.filter(t => t.status !== "abandoned").map(t => t.status)),
	};
}

/** Live subagents (working or waiting; a finished, failed or aborted one has left the board) in spawn order. */
export function liveSubagents(subagents: ReadonlyMap<string, SubagentSnapshot>): SubagentSnapshot[] {
	const live: SubagentSnapshot[] = [];
	for (const agent of subagents.values()) if (isLiveSubagentStatus(agent.status)) live.push(agent);
	return live.sort((a, b) => a.index - b.index);
}

/** A subagent that waits (parked, idle) is live but not at work: the pulse and "Working…" leave it out. */
export function isWaitingSubagent(status: string): boolean {
	return status === "parked" || status === "idle";
}

/** The live subagents that are at work. */
export function workingSubagents(agents: readonly SubagentSnapshot[]): SubagentSnapshot[] {
	return agents.filter(agent => !isWaitingSubagent(agent.status));
}

/** What the board counts, once: its head, the Needs you section, the live region and the strip's label all read these. */
export interface BoardCounts {
	/** Questions and approvals waiting on the person, a plan up for review included. */
	asks: number;
	/** Sessions the agent opened that wait for an answer. */
	children: number;
	/** What needs the person (`sessionAttention`, as the title bar and the sidebar say it); null when nothing does. */
	attention: Attention | null;
	/** What the Needs you section lists: asks and waiting children. */
	needs: number;
	/** Subagents and background jobs (children at work are counted apart, as the board's "Now" lists them apart). */
	running: number;
	/** Sessions the agent opened that run. */
	childrenRunning: number;
	/** Whatever is at work, a parked subagent excluded: the pulse and "Working…" read it. */
	working: number;
	/**
	 * The pulse: a question, an approval or a waiting child (attention), else something works, else nothing.
	 */
	pulse: "waiting" | "working" | "idle";
}

export function boardCounts(input: {
	asks: readonly AskKind[];
	childrenWaiting: number;
	childrenRunning: number;
	agents: number;
	agentsWorking: number;
	jobs: number;
	/** The turn runs, or an Autopilot run does. */
	turnWorking: boolean;
}): BoardCounts {
	const attention = sessionAttention({ asks: input.asks, childrenWaiting: input.childrenWaiting });
	const needs = attention?.count ?? 0;
	const working = input.agentsWorking + input.jobs + input.childrenRunning + (input.turnWorking ? 1 : 0);
	return {
		asks: input.asks.length,
		children: input.childrenWaiting,
		attention,
		needs,
		running: input.agents + input.jobs,
		childrenRunning: input.childrenRunning,
		working,
		pulse: input.asks.length + input.childrenWaiting > 0 ? "waiting" : working > 0 ? "working" : "idle",
	};
}
