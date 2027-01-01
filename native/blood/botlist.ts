import { botOrderKey, reorderKeys } from "../../src/renderer/components/bots/bot-view";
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
}
