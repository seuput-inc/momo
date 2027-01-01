import {
	BOT_SORTS,
	type BotFacts,
	botOrderKey,
	foldedFaces,
	freeBotName,
	keepUnshownOrder,
	reorderKeys,
	sortBots,
} from "../../src/renderer/components/bots/bot-view";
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
	const facts = (seed: number) => {
		const map = new Map<string, BotFacts>();
		keys.forEach((key, i) => {
			const bits = (seed + 7 * i) % 17;
			if (bits !== 16)
				map.set(key, {
					needsYou: bits & 1,
					failed: !!(bits & 2),
					unread: !!(bits & 4),
					working: !!(bits & 8),
					latest: new Date(1000 * (bits % 4)).toISOString(),
					line: { kind: "idle" },
				});
		});
		return map;
	};
	const rosters = subsets.flatMap(list =>
		Array.from({ length: 17 }, (_, i) => ({ shown: bots.filter(b => list.includes(botOrderKey(b))), map: facts(i) })),
	);
	compare(
		"bot_faces",
		rosters.map(({ shown, map }) =>
			shown.map(b => {
				const key = botOrderKey(b);
				const fact = map.get(key);
				return {
					key,
					needs: !!fact?.needsYou,
					failed: !!fact?.failed,
					working: !!fact?.working,
					unread: !!fact?.unread,
				};
			}),
		),
		(_, i) => foldedFaces(rosters[i].shown, rosters[i].map).map(botOrderKey),
	);
	const collator = new Intl.Collator(undefined, { sensitivity: "base" });
	const orders = [[], keys, keys.toReversed(), refs.map(r => r.id), ["a", "b", keys[1]], ["missing", "a", "a"]];
	const sorts = Array.from({ length: 17 }, (_, seed) => facts(seed)).flatMap(map =>
		orders.flatMap(order => BOT_SORTS.flatMap(mode => [true, false].map(hide => ({ map, order, mode, hide })))),
	);
	compare(
		"bot_sort",
		sorts.map(({ map, order, mode, hide }) => ({
			order,
			mode,
			hide,
			rows: bots.map(b => {
				const key = botOrderKey(b);
				const f = map.get(key);
				return {
					key,
					id: b.id,
					paused: b.paused,
					created: Date.parse(b.createdAt),
					recent: Date.parse(f?.latest ?? b.createdAt),
					needs: !!f?.needsYou,
					nameRank: bots.filter(other => collator.compare(other.name, b.name) < 0).length,
					keyRank: keys.filter(other => other.localeCompare(key) < 0).length,
				};
			}),
		})),
		(_, i) => {
			const { map, order, mode, hide } = sorts[i];
			return sortBots(bots, mode, order, map, hide).map(botOrderKey);
		},
	);
	const naming = ["Bot", "BOT", "봇🚀", "Alpha 2", " A ", "İzmir", "ΣΟΣ", ""].flatMap(name =>
		Array.from({ length: 128 }, (_, mask) => {
			const taken = [
				name,
				name.toLocaleLowerCase(),
				name + " 2",
				name + " 3",
				name + " 4",
				name + " 5",
				name + " 02",
			].filter((_, i) => mask & (1 << i));
			return { name, taken };
		}),
	);
	compare(
		"bot_name",
		naming.map(({ name, taken }) => ({
			name,
			folded: name.toLocaleLowerCase(),
			taken: taken.map(n => n.toLocaleLowerCase()),
		})),
		(_, i) => {
			const { name, taken } = naming[i];
			return freeBotName(
				name,
				taken.map(name => ({ ...bots[0], name })),
			);
		},
	);
}
