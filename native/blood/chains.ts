import { moveEntry, removeEntry, selectorKind } from "../../src/renderer/components/settings/fallback-chains";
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
}
