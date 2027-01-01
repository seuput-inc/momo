import {
	moveEntry,
	removeEntry,
	selectorKind,
	serializeChains,
	withChain,
	withoutChain,
} from "../../src/renderer/components/settings/fallback-chains";
import type { Compare } from "./verify";

export function verifyChains(compare: Compare) {
	const tokens = ["", "default", "DEFAULT", "role", "*", "a*", "모델🚀", " ", "p:q", "a/b", "/", "id:high"];
	const selectors = [
		...tokens,
		...tokens.flatMap(a => tokens.flatMap(b => [a + "/" + b, a + "/" + b + "/*", a + "/" + b + "/id"])),
	];
	compare("chain_selector", selectors, key => {
		const s = selectorKind(key);
		return {
			kind: s.kind,
			provider: "provider" in s ? s.provider : null,
			id: "id" in s ? s.id : null,
			role: "role" in s ? s.role : null,
		};
	});
	const entries = ["a/b", "a/*", "role", "p/q:high", "한글🚀"];
	const lists = [
		[],
		...entries.flatMap(a => [
			[a],
			...entries.flatMap(b => [
				[a, b],
				[a, b, a],
				[a, a, b, a],
			]),
		]),
	];
	const positions = lists.flatMap(chain =>
		Array.from({ length: chain.length + 4 }, (_, i) => ({ chain, index: i - 2 })),
	);
	compare(
		"chain_move",
		positions.flatMap(p => ([-1, 1] as const).map(delta => ({ ...p, delta }))),
		({ chain, index, delta }) => moveEntry(chain, index, delta),
	);
	compare("chain_remove", positions, ({ chain, index }) => removeEntry(chain, index));
	// Encode values separately so edits preserve even unrecognized records.
	const pack = (record: Record<string, unknown>) =>
		Object.entries(record).map(([key, value]) => ({ key, value: JSON.stringify(value) }));
	const keys = [
		"default",
		"p/*",
		"p/a",
		"role",
		"한글",
		"__proto__",
		"constructor",
		"0",
		"2",
		"10",
		"01",
		"4294967294",
		"4294967295",
		"",
	];
	const values: unknown[] = [null, false, [], ["p/a"], { custom: 1 }, ["x", 2], "legacy"];
	const records = [
		{},
		...keys.flatMap((key, i) => [
			Object.fromEntries([[key, values[i % values.length]]]),
			Object.fromEntries(
				[key, "10", "default", "2", "p/*", "0"].map((k, j) => [k, values[(i + j) % values.length]]),
			),
		]),
	];
	const targets = records.flatMap(record => keys.map(key => ({ record, key })));
	const puts = targets.flatMap(target => [[], ["p/a"], ["role", "p/*", "role"]].map(chain => ({ ...target, chain })));
	compare(
		"chain_put",
		puts.map(({ record, key, chain }) => ({ rows: pack(record), key, value: JSON.stringify(chain) })),
		(_, i) => {
			const { record, key, chain } = puts[i];
			return pack(withChain(record, key, chain));
		},
	);
	compare(
		"chain_unset",
		targets.map(({ record, key }) => ({ rows: pack(record), key })),
		(_, i) => {
			const { record, key } = targets[i];
			const next = serializeChains(withoutChain(record, key));
			return next ? pack(next) : null;
		},
	);
}
