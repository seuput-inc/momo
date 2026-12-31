import { type HomeWork, homeItemRank } from "../../src/renderer/components/bots/bot-home-order";
import {
	boardWork,
	displayStatus,
	itemGroup,
	itemReason,
	statusName,
} from "../../src/renderer/components/bots/items/item-status";
import { ITEM_STAGES, ITEM_STATUSES, WORKER_STARTS } from "../../src/shared/bots";
import type { Compare } from "./verify";

export function verifyBoard(compare: Compare) {
	const workers: (HomeWork | undefined)[] = [undefined, ...WORKER_STARTS, "running", "review", "reviewing", "merge"];
	const states = ITEM_STATUSES.flatMap(status => workers.map(work => ({ status, work })));
	const staged = states.flatMap(state => [undefined, ...ITEM_STAGES].map(stage => ({ ...state, stage })));
	compare("board_work", staged, row => boardWork(row, row.work) ?? null);

	const flags = [false, true];
	const groups = states.flatMap(state =>
		flags.flatMap(snoozed => flags.map(paused => ({ ...state, snoozed, paused }))),
	);
	compare("board_group", groups, r => itemGroup(r.status, r.work, r.snoozed, r.paused));

	const key = (value: string) => value;
	compare("board_caption", groups, r => {
		const display = displayStatus(r.status, r.work, r.snoozed, r.paused);
		return { display, label: statusName(display, key), reason: itemReason(r.status, r.work, r.paused, key) ?? null };
	});

	const ranks = [
		...groups,
		...["", "review", "merge", "future"].flatMap(status =>
			workers.flatMap(work => flags.flatMap(snoozed => flags.map(paused => ({ status, work, snoozed, paused })))),
		),
	];
	compare("home_rank", ranks, r => {
		const rank = homeItemRank(r.status, r.work, r.snoozed, r.paused);
		return Number.isFinite(rank) ? rank : null;
	});
}
