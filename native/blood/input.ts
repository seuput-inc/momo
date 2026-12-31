import { normalizeQuery } from "../../src/renderer/lib/command-search";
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
}
