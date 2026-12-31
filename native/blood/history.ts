import { isCommentEvent, isReopen } from "../../src/renderer/components/bots/items/item-model";
import { ITEM_EVENT_ACTORS, ITEM_EVENT_KINDS, ITEM_STATUSES } from "../../src/shared/bots";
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
}
