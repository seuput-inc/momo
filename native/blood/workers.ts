import { workerMark } from "../../src/renderer/components/bots/bot-view";
import { type BotWorker, WORKER_STARTS } from "../../src/shared/bots";
import type { Compare } from "./verify";

const at = "2026-01-01T00:00:00Z";
function pack(worker?: BotWorker) {
	return (
		worker && {
			state: worker.state,
			startup: worker.startup,
			phase: worker.live?.phase,
			reviewer: !!worker.reviewer,
			branch: !!worker.branch,
		}
	);
}
export function verifyWorkers(compare: Compare) {
	const starts = [undefined, ...WORKER_STARTS];
	const workers: (BotWorker | undefined)[] = [undefined];
	for (const state of ["working", "idle", "closed"] as const)
		for (const startup of starts)
			for (const phase of [undefined, "starting", "thinking"])
				for (const reviewer of [undefined, true] as const)
					for (const branch of [null, "", "topic"])
						workers.push({
							state,
							startup,
							live: phase ? { phase } : undefined,
							reviewer,
							branch,
							session: "demo",
							title: "demo",
							cwd: "/demo",
							since: at,
						});
	compare(
		"worker_mark",
		workers.map(worker => ({ worker: pack(worker) })),
		(_, i) => workerMark(workers[i]) ?? null,
	);
}
