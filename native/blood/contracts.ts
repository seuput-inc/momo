import { githubConclusionPassed } from "../../src/shared/github-checks";
import type { Compare } from "./verify";

export function verifyContracts(compare: Compare) {
	const conclusions = new Set([
		"",
		"failure",
		"cancelled",
		"error",
		"timed_out",
		"action_required",
		"stale",
		"sKipped",
	]);
	for (const word of ["success", "neutral", "skipped"]) {
		for (let mask = 0; mask < 1 << word.length; mask++) {
			conclusions.add([...word].map((c, i) => (mask & (1 << i) ? c.toUpperCase() : c)).join(""));
		}
		conclusions.add(" " + word);
		conclusions.add(word + "\n");
	}
	compare("check_result", [...conclusions], githubConclusionPassed);
}
