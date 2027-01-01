import { botOrderKey, keepUnshownOrder, reorderKeys } from "../../src/renderer/components/bots/bot-view";
import type { Bot } from "../../src/shared/bots";
import type { Compare } from "./verify";

export function verifyBotList(compare: Compare) {
	const refs = [{ id: "a" }, { id: "a", device: "desk" }, { id: "b" }, { id: "봇🚀", device: "phone" }, { id: "c" }];
	const keys = refs.map(botOrderKey);
	const subsets = Array.from({ length: 1 << refs.length }, (_, mask) => keys.filter((_, i) => mask & (1 << i)));
	const choices = [...keys, "missing"];
	compare(
		"bot_drag",
		[...subsets, [keys[0], keys[1], keys[0]]].flatMap(keys =>
			choices.flatMap(active => choices.map(over => ({ keys, active, over }))),
		),
		({ keys, active, over }) => reorderKeys(keys, active, over),
	);
	const bots: Bot[] = refs.map((ref, i) => ({
		...ref,
		name: ["Beta", "Alpha", "alpha", "봇", "Gamma"][i],
		folder: "/demo/" + i,
		home: "/demo/" + i + "/home",
		sessions: [],
		paused: i % 2 === 1,
		model: null,
		autoApprove: false,
		reach: [],
		staleDays: 7,
		createdAt: new Date(1000 * (i % 3)).toISOString(),
	}));
	const savedOrders = [...subsets, ["hidden", "a", "hidden", "b", "a"], refs.map(r => r.id), keys.toReversed()];
	const edits = subsets.flatMap(visible =>
		savedOrders.map(saved => ({
			saved,
			shown: bots.filter(b => visible.includes(botOrderKey(b))),
			next: visible.toReversed(),
		})),
	);
	compare(
		"bot_keep",
		edits.map(({ saved, shown, next }) => ({ saved, ids: shown.map(b => b.id), next })),
		(_, i) => {
			const { saved, shown, next } = edits[i];
			return keepUnshownOrder(saved, shown, next);
		},
	);
}
