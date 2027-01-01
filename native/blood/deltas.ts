import { olderSessionListVersion } from "../../src/shared/session-list-delta";
import type { Compare } from "./verify";

export function verifyDeltas(compare: Compare) {
	const versions = [
		"",
		"run",
		"run.",
		"run.bad",
		"run.02.extra",
		...["", "run", "다른"].flatMap(epoch => [0, 1, 2, 9, 10, 100, Number.MAX_SAFE_INTEGER].map(n => `${epoch}.${n}`)),
	];
	compare(
		"catalog_version",
		versions.flatMap(a => versions.map(b => ({ a, b }))),
		({ a, b }) => olderSessionListVersion(a, b),
	);
}
