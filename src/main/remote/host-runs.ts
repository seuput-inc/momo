/**
 * Autopilot runs a paired device started on this computer (hosted-autopilot.ts), by worktree root: main's client of
 * the core's `hostRuns` hub instance (`native/momo/crates/remote/src/remote/host_runs.rs`), which keeps the charges
 * and their file (`autopilot-device-runs.json`) and answers from memory, so LocalHostServices reads them in the same
 * tick as before (`runEvents`, `autopilotNotice`, a device's view of a charged run).
 *
 * Every call sits on a run's or a tab's event path: a core that cannot be reached reads as no charge there and a
 * change it cannot take is logged, never thrown.
 */
import { hub } from "../core/hub";

export interface RunCharge {
	device: string;
	session?: string;
}

export class HostRuns {
	readonly #file: string | undefined;
	#id: number | null = null;

	/** `file`: where the charges live across a relaunch; absent, they are kept in the core's memory only. */
	constructor(file: string | undefined) {
		this.#file = file;
	}

	/** The core's instance, opened on first use and again after a lost core (which reads the file again). */
	#instance = (): number => {
		if (this.#id !== null) return this.#id;
		const opened = hub().nextId();
		hub().open(opened, "hostRuns", this.#file ? { file: this.#file } : {}, {
			item: () => {},
			ask: question => {
				throw new Error(`hostRuns asks nothing (${question})`);
			},
			lost: () => {
				if (this.#id === opened) this.#id = null;
			},
		});
		this.#id = opened;
		return opened;
	};

	/** The run at `root` is `device`'s until it ends (`session`: the run's session file, when known). */
	charge(root: string, device: string, session?: string): void {
		this.#change("charge", { root, device, ...(session ? { session } : {}) });
	}

	/** The run at `root` ended: nothing of it counts any more. */
	end(root: string): void {
		this.#change("end", { root });
	}

	/** A run's start or end already happened: a core that cannot take it is logged, never thrown into the caller. */
	#change(method: "charge" | "end", params: Record<string, string>): void {
		try {
			hub().callOnce(this.#instance, method, params);
		} catch (error) {
			console.warn(`[remote-host] run charge not kept (${method}): ${error}`);
		}
	}

	/** Who the run at `root` is charged to, or null. */
	of(root: string): RunCharge | null {
		try {
			return hub().callOnce<RunCharge | null>(this.#instance, "of", { root });
		} catch {
			return null;
		}
	}

	/** Whether `session` belongs to a charged run: its window tab's run `root`, or the run's own session. */
	charged(session: string, root: string | undefined): boolean {
		try {
			return hub().callOnce<boolean>(this.#instance, "charged", {
				session,
				...(root !== undefined ? { root } : {}),
			});
		} catch {
			return false;
		}
	}

	/** Lets go of the core's instance. */
	close(): void {
		if (this.#id !== null) hub().close(this.#id);
		this.#id = null;
	}
}
