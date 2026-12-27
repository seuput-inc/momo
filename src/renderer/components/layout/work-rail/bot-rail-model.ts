import type { BotWorker } from "../../../../shared/bots";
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
export function workerRate(workers: readonly Pick<BotWorker, "session" | "state" | "live">[]) {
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
