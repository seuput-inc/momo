import { backoff, type Freshness, shouldReread } from "../../src/renderer/lib/github-freshness";
import { usagePollDelay } from "../../src/renderer/lib/usage-reports";
import type { Compare } from "./verify";

export function verifyTiming(compare: Compare) {
	const rounds = [0, 1, 2, 3, 4, 5, 6, 10, 31, 32, 53, 63, 64, 1023, 1024, Number.MAX_SAFE_INTEGER];
	compare("poll_delay", rounds, n => ({ github: backoff(n), usage: usagePollDelay(n) }));

	const reads: { now: number; prior?: Freshness }[] = [];
	for (const now of [0, 1, 59999, 60000, 60001, 1700000000000]) {
		reads.push({ now });
		for (const readAt of new Set([
			0,
			now + 1,
			now,
			...[59999, 60000, 60001].map(age => now - age).filter(x => x >= 0),
		]))
			for (const holdUntil of new Set([0, Math.max(0, now - 1), now, now + 1]))
				for (const failures of [0, 1, 5]) reads.push({ now, prior: { readAt, holdUntil, failures } });
	}
	compare("read_due", reads, r => shouldReread(r.prior, r.now));
}
