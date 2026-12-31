import { isCommentEvent, isReopen, stepFrom } from "../../src/renderer/components/bots/items/item-model";
import {
	ITEM_EVENT_ACTORS,
	ITEM_EVENT_KINDS,
	ITEM_EVIDENCE_SOURCES,
	ITEM_EVIDENCE_STATUSES,
	ITEM_STATUSES,
	linkedWorkerIndex,
	reviewPassed,
} from "../../src/shared/bots";
import { othersLast } from "../../src/shared/item-activity";
import type { Compare } from "./verify";

export function verifyHistory(compare: Compare) {
	const statuses = [undefined, ...ITEM_STATUSES, "review", "merge", ""];
	const events = ITEM_EVENT_KINDS.flatMap(kind =>
		statuses.flatMap(from => statuses.map(text => ({ kind, from, text }))),
	);
	compare("item_event", events, row => {
		const event = { ...row, id: 1, at: "", actor: "bot" as const };
		return { comment: isCommentEvent(event), reopen: isReopen(event) };
	});

	const actors = ITEM_EVENT_ACTORS.flatMap(actor => [0, 1, 2, 99, Number.MAX_SAFE_INTEGER].map(id => ({ actor, id })));
	const tails: (typeof actors)[] = [[]];
	for (const a of actors) {
		tails.push([a]);
		for (const b of actors) {
			tails.push([a, b]);
			for (const c of actors) tails.push([a, b, c]);
		}
	}
	compare("others_last", tails, tail => othersLast(tail.map(e => ({ ...e, at: "", kind: "commented" }))));

	const records = ITEM_EVIDENCE_SOURCES.flatMap(source => ITEM_EVIDENCE_STATUSES.map(status => ({ source, status })));
	const histories: (typeof records | undefined)[] = [undefined, []];
	for (const a of records) {
		histories.push([a]);
		for (const b of records) {
			histories.push([a, b]);
			if (a.source === "review") for (const c of records) histories.push([a, b, c]);
		}
	}
	const reviews = histories.flatMap(evidence =>
		([true, undefined] as const).map(reviewPassed => ({ reviewPassed, evidence })),
	);
	compare("review_result", reviews, r =>
		reviewPassed({
			reviewPassed: r.reviewPassed,
			evidence: r.evidence?.map((e, generation) => ({ ...e, report: "", command: "", generation })),
		}),
	);

	const ids = ["", "a", "한", "🚀"];
	const orders: string[][] = [[]];
	for (const a of ids) {
		orders.push([a]);
		for (const b of ids) {
			orders.push([a, b]);
			for (const c of ids) orders.push([a, b, c]);
		}
	}
	const moves = orders.flatMap(order =>
		[...ids, "missing"].flatMap(id => ([-1, 1] as const).map(direction => ({ order, id, direction }))),
	);
	compare("item_step", moves, m => stepFrom(m.order, m.id, m.direction));

	const pool = [undefined, "east", "west"].flatMap(device =>
		[undefined, "one", "two"].map(itemId => ({
			session: "shared",
			device,
			itemId,
			holdsItem: itemId ? (true as const) : undefined,
		})),
	);
	const links = [];
	for (const a of pool)
		for (const b of pool)
			for (const item of [undefined, "one", "two", "other"])
				for (const ref of ["shared", "tab", "unique", "gone"]) {
					const workers = [
						{ ...a, tabId: "tab" },
						{ ...b, tabId: "second" },
						{ session: "unique", device: "west", tabId: "tab" },
					];
					links.push({ workers, item, ref });
				}
	compare("linked_workers", links, q => {
		const workers = q.workers.map((w, index) => ({
			...w,
			index,
			title: "",
			cwd: "",
			branch: null,
			since: "",
			state: "idle" as const,
		}));
		return linkedWorkerIndex(workers)(q.ref, q.item).map(w => w.index);
	});
}
