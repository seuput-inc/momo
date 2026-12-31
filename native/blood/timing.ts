import { backoff } from "../../src/renderer/lib/github-freshness";
import { usagePollDelay } from "../../src/renderer/lib/usage-reports";
import type { Compare } from "./verify";

export function verifyTiming(compare: Compare) {
	const rounds = [0, 1, 2, 3, 4, 5, 6, 10, 31, 32, 53, 63, 64, 1023, 1024, Number.MAX_SAFE_INTEGER];
	compare("poll_delay", rounds, n => ({ github: backoff(n), usage: usagePollDelay(n) }));
}
