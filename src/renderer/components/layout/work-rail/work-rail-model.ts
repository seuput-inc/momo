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
	/** Nothing to say: the rail draws nothing. */
	empty: boolean;
}

export function botRailModel<Item>(input: {
	open: readonly Item[];
	needs: readonly Item[];
	workers: readonly BotWorker[];
	routines: number;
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
		empty: needs.length === 0 && running === 0 && workers === 0 && items === 0 && input.routines === 0,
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
