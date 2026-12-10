/** Browser-side timers and page handles for the core's Preview Memory Saver (hub/preview_memory.rs). */
import { type PreviewMemorySaverPolicy, previewMemorySaverPolicy } from "../../shared/preview-memory-saver";
import { hub, sharedInstance } from "../core/hub";
import type { MemoryPressure } from "../memory-sampler";

const instance = sharedInstance("previewMemory");

export function pageProtection(facts: Record<string, unknown>, proactive: boolean): string | null {
	return hub().callOnce(instance, "protection", { ...facts, proactive });
}

export function wakeForCommand(action: string): boolean {
	return hub().callOnce(instance, "wakeForCommand", action);
}

/** Wall-time input for the native awake clock. */
export class AwakeClock {
	constructor(readonly wall: () => number = Date.now) {}
}

interface MemorySaverTimers {
	set(fn: () => void, ms: number): unknown;
	clear(handle: unknown): void;
}

const REAL_TIMERS: MemorySaverTimers = {
	set: (fn, ms) => setTimeout(fn, ms).unref(),
	clear: handle => clearTimeout(handle as NodeJS.Timeout),
};

type FreeAttempt = (urgent: boolean, current: () => boolean) => Promise<boolean>;
type Change =
	| { kind: "shown"; id: string; visible: boolean }
	| { kind: "closed"; id: string }
	| { kind: "settled"; ticket: number; freed: boolean }
	| { kind: "suspend" | "resume" };

interface Plan {
	state: unknown;
	delay: number | null;
	frees: { id: string; ticket: number; urgent: boolean }[];
}

export class PreviewMemorySaver {
	readonly #clock: AwakeClock;
	readonly #timers: MemorySaverTimers;
	readonly #handles = new Map<string, { visible: boolean; free: FreeAttempt }>();
	#policy = previewMemorySaverPolicy(undefined, undefined);
	#state: unknown = null;
	#changes: (Change & { wall: number })[] = [];
	#timer: unknown;

	constructor(clock = new AwakeClock(), timers = REAL_TIMERS) {
		this.#clock = clock;
		this.#timers = timers;
	}

	configure(policy: PreviewMemorySaverPolicy): void {
		this.#policy = policy;
		if (this.#handles.size) this.#step();
	}

	suspend(): void {
		this.#change({ kind: "suspend" });
	}

	resume(): void {
		this.#change({ kind: "resume" });
	}

	shown(id: string, visible: boolean, free: FreeAttempt): void {
		const previous = this.#handles.get(id);
		if (previous?.visible === visible) {
			previous.free = free;
			return;
		}
		this.#handles.set(id, { visible, free });
		this.#change({ kind: "shown", id, visible });
	}

	closed(id: string): void {
		if (this.#handles.delete(id)) this.#change({ kind: "closed", id });
	}

	sample(pressure: MemoryPressure | null | undefined): void {
		if (this.#handles.size) this.#step(pressure);
	}

	#change(change: Change): void {
		this.#changes.push({ ...change, wall: this.#clock.wall() });
		this.#step();
	}

	#step(trigger?: MemoryPressure | "timer" | null): void {
		if (this.#timer !== undefined) this.#timers.clear(this.#timer);
		let plan: Plan;
		try {
			plan = hub().callOnce<Plan>(instance, "step", {
				state: this.#state,
				changes: this.#changes,
				wall: this.#clock.wall(),
				...this.#policy,
				trigger,
			});
		} catch {
			// A lost reply made no browser effects. Replay visibility, sleep and completions from the
			// last acknowledged checkpoint, in order, before asking for another deadline.
			this.#timer = this.#timers.set(() => this.#step(), 1_000);
			return;
		}
		this.#changes = [];
		this.#state = plan.state;
		this.#timer = plan.delay === null ? undefined : this.#timers.set(() => this.#step("timer"), plan.delay);
		for (const { id, ticket, urgent } of plan.frees) void this.#free(id, ticket, urgent);
	}

	async #free(id: string, ticket: number, urgent: boolean): Promise<void> {
		let freed = false;
		try {
			const handle = this.#handles.get(id);
			if (handle) freed = await handle.free(urgent, () => this.#handles.get(id) === handle);
		} catch {
			// A failed page read or close counts as a refused free.
		}
		this.#change({ kind: "settled", ticket, freed });
	}
}

let installed: PreviewMemorySaver | null = null;

/** The app's one Memory Saver: main configures it (index.ts), every preview host reports to it (host.ts). */
export function previewMemorySaver(): PreviewMemorySaver {
	installed ??= new PreviewMemorySaver();
	return installed;
}

/** Tests: a saver on their own clock. */
export function setPreviewMemorySaver(saver: PreviewMemorySaver | null): void {
	installed = saver;
}
