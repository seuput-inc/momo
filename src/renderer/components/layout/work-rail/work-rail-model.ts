/**
 * What the work rail says (WorkRail.tsx), as plain data: a bot's operations and a session's todo progress. Pure, so
 * the rail's rules are tested without a store.
 */
import type { BotWorker } from "../../../../shared/bots";
import type { TodoPhase } from "../../../../shared/rpc-types";

import { roundedBotRate } from "../../bots/bot-rate";

export interface BotRailModel<Item> {
	/** Open items waiting on the owner's answer, in the order the panel lists them. */
	needs: readonly Item[];
	/** Workers at work now. */
	running: number;
	/** Every worker the bot has not closed. */
	workers: number;
	/** Finished workers with a branch: the merges the rail can ask for, newest first. */
	mergeable: readonly BotWorker[];
	/** Planned items and items waiting on a dependency. */
	waiting: number;
	routines: number;
	/**
	 * Nothing to act on or watch now (#73): no question, no worker at work, no branch to merge, no item in progress.
	 * The rail draws nothing (0 px); planned items and routines alone never raise it, they ride along once it shows.
	 */
	empty: boolean;
}

export function botRailModel<Item>(input: {
	waiting: number;
	needs: readonly Item[];
	workers: readonly BotWorker[];
	routines: number;
	/** In-progress items when the host lists no running workers. */
	working?: number;
}): BotRailModel<Item> {
	const needs = input.needs;
	const running = input.workers.filter(worker => worker.state === "working").length || input.working || 0;

	const workers = input.workers.filter(worker => worker.state !== "closed").length;
	const mergeable = input.workers.filter(worker => worker.state === "idle" && !!worker.branch).toReversed();

	return {
		needs,
		running,
		workers,
		mergeable,
		waiting: input.waiting,
		routines: input.routines,
		empty: needs.length === 0 && running === 0 && mergeable.length === 0,
	};
}

/** One sample per streaming worker session. Item lines may aggregate several workers, so never average those. */
export function workerRate(workers: readonly BotWorker[]) {
	const seen = new Set<string>();
	let sum = 0;
	let estimated = false;
	for (const worker of workers) {
		const rate = worker.live?.tokensPerSecond;
		if (worker.state !== "working" || !rate || rate <= 0 || !Number.isFinite(rate) || seen.has(worker.session))
			continue;
		seen.add(worker.session);
		sum += rate;
		estimated ||= !!worker.live?.estimatedRate;
	}
	const rate = seen.size ? roundedBotRate(sum / seen.size) : undefined;
	return rate === undefined ? null : { rate, estimated };
}

export interface TodoRail {
	done: number;
	total: number;
	/** The task at work now. */
	active?: string;
	/** The first task still open, while none is at work. */
	next?: string;
}

/** The session's todo list as one line: done of total, and the task at work (abandoned tasks count for nothing). */
export function todoRail(phases: readonly TodoPhase[]): TodoRail | null {
	let done = 0;
	let total = 0;
	let active: string | undefined;
	let next: string | undefined;
	for (const phase of phases)
		for (const task of phase.tasks) {
			if (task.status === "abandoned") continue;
			total++;
			if (task.status === "completed") done++;
			else if (task.status === "in_progress") active ??= task.content;
			else next ??= task.content;
		}
	if (total === 0) return null;
	return { done, total, ...(active ? { active } : next && done < total ? { next } : {}) };
}

/**
 * Whether a project session has work to show (#73): a todo still open, changes (uncommitted files, or commits ahead
 * of or behind the base), a check running or failed, a dev server's port, an agent or child session at work. A clean,
 * idle checkout says nothing: its branch name alone never raises the rail, nor do a finished todo list or checks that
 * all passed. One rule at every width (#415).
 */
export function sessionRailActive(input: {
	todo: TodoRail | null;
	files: number;
	ahead: number;
	behind: number;
	checks: readonly { state: string }[];
	port: boolean;
	agents: number;
}): boolean {
	const todoOpen = !!input.todo && input.todo.done < input.todo.total;
	const changed = input.files > 0 || input.ahead > 0 || input.behind > 0;
	if (todoOpen || changed || input.agents > 0) return true;
	return input.port || input.checks.some(check => check.state === "running" || check.state === "failed");
}
