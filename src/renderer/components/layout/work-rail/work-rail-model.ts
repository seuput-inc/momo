/** A project session's progress and when the rail has work to show. */
import type { TodoPhase } from "../../../../shared/rpc-types";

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
