import type { HomeWork } from "../../src/renderer/components/bots/bot-home-order";
import { boardWork, itemGroup } from "../../src/renderer/components/bots/items/item-status";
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
}
