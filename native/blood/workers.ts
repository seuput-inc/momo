import {
	itemLive,
	itemWorkerDone,
	listedItemWork,
	workerMark,
	workTarget,
} from "../../src/renderer/components/bots/bot-view";
import {
	type BotWorker,
	ITEM_LINK_KINDS,
	ITEM_LINK_STATES,
	ITEM_STATUSES,
	ITEM_WORKER_PRESENCE,
	type Item,
	WORKER_STARTS,
} from "../../src/shared/bots";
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
	const reps = [...new Map(workers.map(w => [JSON.stringify([workerMark(w), w?.state, !!w?.reviewer]), w])).values()];
	const pairs = reps.flatMap(worker =>
		reps.map(other => ({ worker, reviewer: other && { ...other, session: "review" }, guests: [] })),
	);
	const targets = pairs.flatMap(pair =>
		([undefined, "running", "starting", "queued", "review", "reviewing", "merge"] as const).map(work => ({
			pair,
			work,
		})),
	);
	compare(
		"worker_target",
		targets.map(({ pair, work }) => ({ worker: pack(pair.worker), reviewer: pack(pair.reviewer), work })),
		(_, i) => {
			const { pair, work } = targets[i];
			const target = workTarget(work, pair);
			return !target ? null : target === pair.worker ? "worker" : "reviewer";
		},
	);
	const base: Item = {
		id: "i1",
		bot: "a",
		number: 1,
		session: "demo",
		title: "demo",
		status: "working",
		links: [],
		events: [],
		version: 1,
		createdAt: at,
		updatedAt: at,
	};
	const refs: Item["links"] = ITEM_LINK_KINDS.flatMap(kind =>
		[undefined, ...ITEM_LINK_STATES].map(state => ({ kind, state, ref: "x" })),
	);
	const groups = [[], ...refs.map(link => [link]), ...refs.flatMap(a => refs.map(b => [a, b]))];
	const flags = [undefined, true] as const;
	const details = groups.flatMap(links => flags.map(live => ({ ...base, links, live })));
	function activity(item: Item) {
		return { live: !!item.live, links: item.links.map(({ kind, state }) => ({ kind, state })) };
	}
	compare("worker_live", details.map(activity), (_, i) => itemLive(details[i]));
	const report: Item["events"][number] = { id: 1, at, actor: "bot", kind: "worker", state: "done" };
	const histories: Item["events"][] = [
		[],
		[report],
		[{ ...report, state: "blocked" }],
		[{ ...report, kind: "status" }],
	];
	const finished: Item["links"][number] = { kind: "session", state: "done", ref: "x" };
	const samples: Item["links"][] = [
		[],
		[finished],
		[{ ...finished, kind: "file" }],
		[finished, { ...finished, state: "waiting", ref: "y" }],
		[{ ...finished, state: "working" }],
	];
	const items: Item[] = [];
	for (const status of ITEM_STATUSES)
		for (const startup of starts)
			for (const live of flags)
				for (const workerDone of flags)
					for (const links of samples)
						for (const events of histories)
							items.push({ ...base, status, startup, live, workerDone, links, events });
	function completion(item: Item) {
		return {
			status: item.status,
			startup: item.startup,
			activity: activity(item),
			reported: !!item.workerDone,
			events: item.events.map(({ kind, state }) => ({ kind, state })),
		};
	}
	compare("worker_done", items.map(completion), (_, i) => itemWorkerDone(items[i]));
	const listed = items.map((item, i) => ({ item, pair: pairs[(i * 31) % pairs.length] }));
	for (const pair of pairs)
		for (const reviewPassed of flags)
			for (const workerDone of flags) listed.push({ item: { ...base, reviewPassed, workerDone }, pair });
	for (const pair of pairs.filter(p => workerMark(p.worker) === "review" && !p.reviewer))
		for (const workerPresence of ITEM_WORKER_PRESENCE)
			listed.push({ item: { ...base, workerPresence, reviewPassed: true }, pair });
	compare(
		"worker_listed",
		listed.map(({ item, pair }) => ({
			item: completion(item),
			passed: !!item.reviewPassed,
			presence: item.workerPresence,
			worker: pack(pair.worker),
			reviewer: pack(pair.reviewer),
		})),
		(_, i) => listedItemWork(listed[i].item, listed[i].pair) ?? null,
	);
}
