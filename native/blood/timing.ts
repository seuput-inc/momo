import {
	afterFailure,
	afterSuccess,
	backoff,
	type Freshness,
	shouldReread,
} from "../../src/renderer/lib/github-freshness";
import { usagePollDelay } from "../../src/renderer/lib/usage-reports";
import { activityAt } from "../../src/shared/item-activity";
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

	const results = reads.flatMap(r => [null, 0, r.now + 1, r.now + 1234567].map(paused => ({ ...r, paused })));
	compare("read_result", results, r => ({
		success: afterSuccess(r.now),
		failure: afterFailure(
			r.prior,
			r.now,
			r.paused === null
				? { message: "offline" }
				: { code: "gh_paused", message: "paused until " + new Date(r.paused).toISOString() },
		),
	}));

	const times = [null, -1, 0, 1, 999, 1000, 1001, 1700000000000];
	const iso = (ms: number | null) => (ms === null ? undefined : new Date(ms).toISOString());
	const activities = [];
	for (const now of [0, 1, 999, 1000, 1001, 1700000000000])
		for (const changed of times) for (const woke of times) activities.push({ now, changed, woke });
	compare("item_activity", activities, r =>
		activityAt({ updatedAt: iso(r.changed) ?? "invalid", snoozedUntil: iso(r.woke) }, r.now),
	);
}
