/** Sample the OS for stall diagnostics, record pressure, and release the tabs the Rust hibernation engine selects. */
import { readWatchMemory } from "./idle-release";
import { MainRiseClock, memoryRecord, RecordClock } from "./memory-record";
import {
	type HibernateTabInput,
	hibernateConfigure,
	hibernateEvaluate,
	hibernateMark,
	type MemoryReading,
	type ProcessRow,
	watchProcesses,
} from "./memory-sampler";
import type { TagOwner } from "./session-processes";

/** How often memory is read. */
export const SAMPLE_MS = 5_000;

export interface MemoryWatchDeps {
	/** This computer's own tabs and the ones it runs for paired devices, with their omp's pid. */
	tabs(): HibernateTabInput[];
	/** Every session tag and whose it is (`SessionProcesses.owners`); absent: no record of who uses the memory. */
	owners?(): TagOwner[];
	log(message: string, details: Record<string, unknown>): void;
	/** A fixed reading for tests (`MOMO_TEST_MEMORY`, a JSON file read each sample); undefined reads the OS. */
	testReading?: () => MemoryReading | null;
	sampleMs?: number;
	/** Give a quiet tab's omp back (`SidecarPool.releaseIdle`, which checks again first). */
	release?(tabId: string): Promise<boolean> | boolean;
	/** How long a tab stays quiet before it may be released under memory pressure. */
	releaseQuietMs?: number;
	/**
	 * The person's idle stop window (`idle-stop.ts`): a quiet hidden tab sleeps after it even while memory is fine; null
	 * never. Read when the policy is sent, at the first sample and on `policyChanged`; absent leaves the core's default.
	 */
	proactiveQuietMs?: () => number | null;
	/** Every sample as the core read it, null for what it did not answer, with the tabs a listing was read for and
	 * when it was asked for, the moment its processor times stand for (machine-state.ts keeps the last ones). */
	sampled?(
		reading: MemoryReading | null,
		rows: ProcessRow[] | null,
		tabs: readonly HibernateTabInput[],
		readAt: number,
	): void;
}

/** Bytes as GB with one decimal, for log lines. */
function gb(bytes: number): number {
	return Math.round((bytes / 1024 ** 3) * 10) / 10;
}

/**
 * One `memory short` line (or `main memory rising`, `extra` naming the rise): what the OS reads, the largest processes
 * with their size, age and session, and what the sessions, Momo itself and everything else hold. Lists are JSON
 * text, since the runtime log keeps only primitive details. Nothing is written when the processes cannot be listed.
 */
async function recordShort(
	deps: MemoryWatchDeps,
	owners: () => TagOwner[],
	reading: MemoryReading | null,
	message = "memory short",
	extra: Record<string, number> = {},
): Promise<void> {
	const record = await memoryRecord(() => ({ owners: owners(), tabs: deps.tabs() }));
	if (!record) return;
	deps.log(message, {
		level: "warn",
		...extra,
		...(reading
			? { availableGb: gb(reading.availableBytes), totalGb: gb(reading.totalBytes), pressure: reading.pressure }
			: {}),
		sessionsMb: record.sessionsMb,
		momoMb: record.momoMb,
		otherMb: record.otherMb,
		top: JSON.stringify(record.top),
		sessions: JSON.stringify(record.sessions),
	});
}

export interface MemoryWatch {
	/** The idle stop window changed: the core gets the whole policy again now (not at the next sample). */
	policyChanged(): void;
}

/** Start reading memory; while it is short a quiet tab is released and who uses it is written down. */
export function startMemoryWatch(deps: MemoryWatchDeps): MemoryWatch {
	let sampling = false;
	// The core takes a whole policy (a field left out is its default), so every send carries both windows. A policy the
	// core did not take (no answer) is sent again at the next sample.
	let policyVersion = 0;
	let configuredVersion = deps.releaseQuietMs === undefined && deps.proactiveQuietMs === undefined ? 0 : -1;
	const configure = async (): Promise<void> => {
		const version = policyVersion;
		const applied = await hibernateConfigure({
			...(deps.releaseQuietMs !== undefined ? { pressureQuietMs: deps.releaseQuietMs } : {}),
			...(deps.proactiveQuietMs ? { proactiveQuietMs: deps.proactiveQuietMs() } : {}),
		});
		if (applied && configuredVersion < version) configuredVersion = version;
	};
	const clock = new RecordClock();
	const mainRise = new MainRiseClock(Date.now());
	const sample = async (): Promise<void> => {
		if (sampling) return;
		sampling = true;
		try {
			// The OS is read in a test launch too: what a stall writes down is the real computer's state.
			const readAt = Date.now();
			const testReading = deps.testReading?.();
			const [pressure, processes] = await Promise.all([readWatchMemory(testReading), watchProcesses()]);
			const real = pressure?.real ?? null;
			const reading = testReading === undefined ? real : testReading;
			const owners = deps.owners;
			if (owners && reading && pressure && clock.due(Date.now(), pressure.memoryShort))
				await recordShort(deps, owners, reading);
			const rss = process.memoryUsage.rss();
			const rise = mainRise.due(Date.now(), rss);
			if (owners && rise !== null)
				await recordShort(deps, owners, reading, "main memory rising", {
					mainMb: Math.round(rss / 1024 ** 2),
					riseMb: Math.round(rise / 1024 ** 2),
				});
			const release = deps.release;
			const tabs = processes ? deps.tabs() : [];
			deps.sampled?.(real, processes?.rows ?? null, tabs, readAt);
			if (!processes || !release) return;
			if (configuredVersion !== policyVersion) await configure();
			const pass = await hibernateEvaluate({ tabs, nowMs: Date.now(), reading, watchProcesses: processes });
			if (!pass) return;
			for (const candidate of pass.evict) {
				if (!(await release(candidate.tabId))) continue;
				deps.log("memory release", {
					tab: candidate.tabId,
					label: candidate.label,
					gb: gb(candidate.bytes),
					reason: candidate.reason,
					...(reading ? { availableGb: gb(reading.availableBytes), pressure: reading.pressure } : {}),
				});
				void hibernateMark({
					action: "hibernated",
					tabId: candidate.tabId,
					label: candidate.label,
					sessionPath: candidate.sessionPath,
					cwd: candidate.cwd,
					freedBytes: candidate.bytes,
					reason: candidate.reason,
				});
			}
		} finally {
			sampling = false;
		}
	};
	void sample();
	setInterval(() => void sample(), deps.sampleMs ?? SAMPLE_MS).unref();
	return {
		policyChanged() {
			policyVersion += 1;
			void configure();
		},
	};
}
