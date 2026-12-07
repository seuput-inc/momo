/**
 * What the work rail says (WorkRail.tsx), as plain data: a bot's operations and a session's todo progress. Pure, so
 * the rail's rules are tested without a store.
 */
import type { BotWorker } from "../../../../shared/bots";
import type { TodoPhase } from "../../../../shared/rpc-types";

export interface BotRailModel<Item> {
	/** Open items waiting on the owner's answer, in the order the panel lists them. */
	needs: readonly Item[];
	/** Workers at work now. */
	running: number;
	/** Every worker the bot has not closed. */
	workers: number;
	/** The worker the phone's line names: the newest one at work. */
	lead?: BotWorker;
	/** Finished workers with a branch: the merges the rail can ask for, newest first. */
	mergeable: readonly BotWorker[];
	/** Other open items (not waiting on the owner). */
	items: number;
	routines: number;
	/**
	 * Nothing to act on or watch now (#73): no question, no worker at work, no branch to merge, no item in progress.
	 * The rail draws nothing (0 px); planned items and routines alone never raise it, they ride along once it shows.
	 */
	empty: boolean;
}

export function botRailModel<Item>(input: {
	open: readonly Item[];
	needs: readonly Item[];
	workers: readonly BotWorker[];
	routines: number;
	/** How many of `open` are in progress (status `working`). */
	working?: number;
}): BotRailModel<Item> {
	const needs = input.needs;
	const working = input.workers.filter(worker => worker.state === "working");
	const running = working.length;
	const lead = working.at(-1);
	const workers = input.workers.filter(worker => worker.state !== "closed").length;
	const mergeable = input.workers.filter(worker => worker.state === "idle" && !!worker.branch).toReversed();
	const items = input.open.length - needs.length;
	return {
		needs,
		running,
		workers,
		...(lead && { lead }),
		mergeable,
		items,
		routines: input.routines,
		empty: needs.length === 0 && running === 0 && mergeable.length === 0 && (input.working ?? 0) === 0,
	};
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
 * all passed. A phone's line names only the todos, the changes and the agents, so only those raise it there.
 */
export function sessionRailActive(input: {
	todo: TodoRail | null;
	files: number;
	ahead: number;
	behind: number;
	checks: readonly { state: string }[];
	port: boolean;
	agents: number;
	phone: boolean;
}): boolean {
	const todoOpen = !!input.todo && input.todo.done < input.todo.total;
	const changed = input.files > 0 || input.ahead > 0 || input.behind > 0;
	if (todoOpen || changed || input.agents > 0) return true;
	if (input.phone) return false;
	return input.port || input.checks.some(check => check.state === "running" || check.state === "failed");
}
