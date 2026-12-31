import { normalizeQuery } from "../../src/renderer/lib/command-search";
import { listboxTarget } from "../../src/renderer/lib/listbox-nav";
import type { Compare } from "./verify";

export function verifyInput(compare: Compare) {
	const queries = new Set<string>();
	for (const left of ["", " ", "\uFEFF", "\t\n"]) {
		for (const prefix of ["", "/", "///", "/ /", "\\"]) {
			for (const gap of ["", "  ", "\t\n", "\u00a0\u3000", "\u200b", "\u2028"]) {
				for (const word of ["", "run", "이동 / 문서", "🧭-a", "/test/"])
					queries.add(left + prefix + gap + word + gap);
			}
		}
	}
	compare("query_clean", [...queries], normalizeQuery);

	const moves = [0, 1, 2, 4, 5, 6, 11, 32].flatMap(count =>
		Array.from({ length: Math.max(count, 1) }, (_, index) =>
			["ArrowUp", "ArrowDown", "PageUp", "PageDown", "Home", "End", "Enter", "ArrowLeft"].flatMap(key =>
				[true, false].map(wrap => ({ key, index, count, wrap })),
			),
		).flat(),
	);
	compare("list_target", moves, ({ key, index, count, wrap }) => listboxTarget(key, index, count, { wrap }));
}
