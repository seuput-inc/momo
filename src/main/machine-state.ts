/**
 * Two apps lost their core in the same minute of a CI run while unrelated Momo processes stood still too, and no
 * line said whether the computer was starved (memory, disk, processors taken from outside) or Momo's own load held
 * them. So a stall leaves the state around it in `gui-runtime.jsonl` (source `machine-state`): the newest sample
 * taken before it (`when: "before"`) and a fresh one right after (`when: "after"`). Observation only.
 *
 * A sample is the memory watch's reading and process list (memory-watch.ts, every 5 s; the core reads both) beside
 * what main reads of itself and the computer with no core at all, so a sample the core did not answer still says
 * something. Every processor share is of all processors (100: every one busy), so `cpuBusyPct` less `appCpuPct` is
 * what programs that are not Momo's used.
 */
import { cpus, freemem, loadavg, totalmem } from "node:os";
import { core } from "./core/process";
import type { MemoryReading, ProcessRow } from "./memory-sampler";
import { LineBudget } from "./slow-steps";

type Details = Record<string, string | number | boolean>;

/** What is taken for a stall: a core main gave up on, main's thread kept from its timers, main's wait on the core. */
export type StallKind = "core-loss" | "loop" | "hub";

/** From how many ms a slow step of main's thread or of its wait on the core is a stall. */
export const STALL_MS = 2_000;
/** Samples kept: a minute of the watch's. */
export const STATE_SAMPLES = 12;
/** One pair of lines per kind of stall in this long; the stalls between are counted on the next pair (`dropped`). */
export const STATE_REPEAT_MS = 60_000;
/** Pairs an hour over all kinds. */
export const STATE_PAIRS_PER_HOUR = 20;
/**
 * The shortest window a processor share is measured over: a stall's fresh sample lands moments after the watch's own,
 * and a share of a few ms of wall time read 7050 % (parity run 44652689900). A shorter one keeps the older baseline.
 */
export const CPU_WINDOW_MS = 1_000;
/** Baselines kept: a stall's fresh sample right after the watch's still finds one a window old. */
const BASELINES = 4;

/** The newest of `readings` taken at least {@link CPU_WINDOW_MS} before `at`. */
function baseline<T extends { at: number }>(readings: readonly T[], at: number): T | undefined {
	return readings.findLast(reading => at - reading.at >= CPU_WINDOW_MS);
}

/** What main reads of itself and the computer without the core. */
export interface OwnReading {
	at: number;
	/** Processor time this process has used so far, in ms. */
	cpuMs: number;
	freeBytes: number;
	totalBytes: number;
	cpus: number;
	/** Processor time all processors have spent so far, and of it not idle, in ms. */
	cpuTotalMs: number;
	cpuBusyMs: number;
	/** The 1-minute load average; Windows has none. */
	load1?: number;
}

export function readOwn(now = Date.now()): OwnReading {
	const used = process.cpuUsage();
	const all = cpus();
	let total = 0;
	let idle = 0;
	// `irq` is left out: Windows counts it inside `sys`, macOS reports none.
	for (const { times } of all) {
		idle += times.idle;
		total += times.user + times.nice + times.sys + times.idle;
	}
	return {
		at: now,
		cpuMs: (used.user + used.system) / 1_000,
		freeBytes: freemem(),
		totalBytes: totalmem(),
		cpus: all.length,
		cpuTotalMs: total,
		cpuBusyMs: total - idle,
		...(process.platform === "win32" ? {} : { load1: loadavg()[0] ?? 0 }),
	};
}

const mb = (bytes: number): number => Math.round(bytes / 1024 ** 2);
const tenth = (value: number): number => Math.round(value * 10) / 10;
const share = (part: number, whole: number): number => tenth((100 * part) / whole);

/**
 * What two of main's own readings say: memory, how busy the processors were between them and how much of them this
 * process took. A blocked main cannot take this sample; the shell watchdog samples its PID independently.
 */
export function ownFacts(own: OwnReading, before: OwnReading): Details {
	const total = own.cpuTotalMs - before.cpuTotalMs;
	const wall = (own.at - before.at) * own.cpus;
	return {
		availMB: mb(own.freeBytes),
		totalMB: mb(own.totalBytes),
		cpus: own.cpus,
		...(total > 0 ? { cpuBusyPct: share(own.cpuBusyMs - before.cpuBusyMs, total) } : {}),
		...(own.load1 !== undefined ? { load1: Math.round(own.load1 * 100) / 100 } : {}),
		...(wall > 0 ? { mainCpuPct: share(own.cpuMs - before.cpuMs, wall) } : {}),
	};
}

/** Momo's own processes, as main knows them without asking the core. */
export interface OwnPids {
	main: number;
	/** The window's shell, when main runs under one. */
	host?: number;
	core?: number;
}

export interface MachineStateDeps {
	log(message: string, details: Details): void;
	/** A fresh reading and process list (memory-sampler.ts): null for the one the core did not answer in time. */
	read(): Promise<readonly [MemoryReading | null, ProcessRow[] | null]>;
	/** How long `read` waits for the core (`SAMPLE_TIMEOUT_MS`): a fresh sample that took this long is `timedOut`. */
	timeoutMs: number;
	pids(): OwnPids;
	/** The longest main's thread was lately kept from its timers (slow-steps.ts `loopMaxMs`). */
	loopMaxMs?(): number | null;
	own?: (now: number) => OwnReading;
	now?: () => number;
}

export class MachineState {
	readonly #deps: MachineStateDeps;
	readonly #now: () => number;
	readonly #readOwn: (now: number) => OwnReading;
	#samples: Array<{ at: number; facts: Details }> = [];
	/** main's last readings of itself, oldest first: a share is measured from the newest one `CPU_WINDOW_MS` old. */
	#owns: OwnReading[];
	/** Each tab's omp (on Windows its launcher), as the watch last handed them: asking the pool is a wait on the core. */
	#omps: readonly number[] = [];
	/** Replay the watch's listings only on reconnect so the first sample still spans the core loss. */
	#replay: Array<{ at: number; rows: readonly ProcessRow[] }> = [];
	#generation: number | undefined;
	readonly #written = new Map<StallKind, number>();
	readonly #budget = new LineBudget(STATE_PAIRS_PER_HOUR);
	#kept = 0;

	constructor(deps: MachineStateDeps) {
		this.#deps = deps;
		this.#now = deps.now ?? Date.now;
		this.#readOwn = deps.own ?? readOwn;
		this.#owns = [this.#readOwn(this.#now())];
	}

	/**
	 * One sample: the reading and the process list as the core gave them, null for what it did not answer, and the
	 * tabs' omps when the caller knows them now.
	 */
	async sample(
		reading: MemoryReading | null,
		rows: readonly ProcessRow[] | null,
		omps?: readonly number[],
		readAt?: number,
	): Promise<Details> {
		if (rows && omps) this.#omps = omps;
		const now = this.#now();
		const own = this.#readOwn(now);
		const facts = ownFacts(own, baseline(this.#owns, now) ?? own);
		this.#owns = [...this.#owns, own].slice(-BASELINES);
		const loopMs = this.#deps.loopMaxMs?.();
		if (typeof loopMs === "number") facts.elMaxMs = loopMs;
		// Publish main's independent observation immediately: stalled() may run while
		// the core is answering, or in its loss hook, and must never wait on it.
		facts.core = "no answer";
		this.#samples.push({ at: now, facts });
		if (this.#samples.length > STATE_SAMPLES) this.#samples.shift();
		if (!reading && !rows) return facts;
		const client = core();
		const at = readAt ?? now;
		const generation = client.generation;
		const restore = this.#generation !== generation ? this.#replay : undefined;
		if (rows) this.#replay = [...this.#replay, { at, rows }].slice(-BASELINES);
		// The watch already finished its OS reads. Merely summarizing those must
		// never start a replacement if its core disappeared in the meantime.
		if (!generation) return facts;
		const { totalBytes, availableBytes, pressure, ...machine } = reading ?? {};
		const answer = client.call<Details>(
			"stats.machineSample",
			{
				at,
				reading: reading && { totalBytes, availableBytes, pressure, machine },
				rows,
				cpus: own.cpus,
				pids: this.#deps.pids(),
				omps: this.#omps,
				restore,
			},
			{ timeoutMs: this.#deps.timeoutMs, generation },
		);
		this.#generation = generation;
		try {
			const { result } = await answer;
			delete facts.core;
			Object.assign(facts, result);
		} catch {
			// A timeout leaves the caller unsure which listing that core recorded.
			if (this.#generation === generation) this.#generation = undefined;
		}
		return facts;
	}

	/** A `slow-step` line was written (slow-steps.ts): a stall when main's thread or its wait on the core stood this long. */
	slowStep(details: Details): void {
		const kind = details.kind;
		if ((kind === "loop" || kind === "hub") && Number(details.ms) >= STALL_MS) this.stalled(kind);
	}

	/** A stall was logged: the newest sample before it now, a fresh one once the core answered or its time ran out. */
	stalled(kind: StallKind): void {
		const now = this.#now();
		const last = this.#written.get(kind);
		if (last !== undefined && now - last < STATE_REPEAT_MS) {
			this.#kept++;
			return;
		}
		const over = this.#budget.take(now);
		if (over === null) return;
		this.#written.set(kind, now);
		const dropped = over + this.#kept;
		this.#kept = 0;
		const newest = this.#samples[this.#samples.length - 1];
		if (newest)
			this.#deps.log(`${kind} before`, {
				trigger: kind,
				when: "before",
				ageMs: now - newest.at,
				...newest.facts,
				trail: this.#samples
					.map(({ facts }) => [facts.availMB, facts.cpuBusyPct ?? "-", facts.appCpuPct ?? "-"].join("/"))
					.join(" "),
			});
		// On a later turn: a core's loss is told before main lets go of that core, and this read must reach the next one.
		setTimeout(() => void this.#after(kind, now, dropped), 0);
	}

	async #after(kind: StallKind, at: number, dropped: number): Promise<void> {
		const readAt = this.#now();
		const [reading, rows] = await this.#deps.read().catch(() => [null, null] as const);
		const facts = await this.sample(reading, rows, undefined, readAt);
		const afterMs = this.#now() - at;
		this.#deps.log(`${kind} after`, {
			trigger: kind,
			when: "after",
			afterMs,
			...facts,
			...(afterMs >= this.#deps.timeoutMs ? { timedOut: true } : {}),
			...(dropped > 0 ? { dropped } : {}),
		});
	}
}
