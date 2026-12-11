import { codedError, isIpcErrorCode } from "../shared/ipc-error-codes";
import { CoreError, core } from "./core/process";

export type StatsRead = { ready: true; data: unknown } | { ready: false; exhausted: boolean };
export interface StatsLaunch {
	command: string;
	args: string[];
	/** Overlaid on the inherited environment. */
	env?: NodeJS.ProcessEnv;
	/**
	 * The omp the host reads: the core then starts it over its spawn environment with this omp's folders on PATH
	 * (`omp_run_env`), `env` and what main set since the core started over it.
	 */
	omp?: string;
}

let nextId = 0;

/** The core owns the child, its port and both restart budgets. A fresh read reopens the host after core loss. */
export class StatsServerManager {
	readonly #id = ++nextId;
	readonly #launch: StatsLaunch;
	#opened?: { generation: number; promise: Promise<void> };
	#stopping?: Promise<void>;

	constructor(launch: StatsLaunch) {
		this.#launch = launch;
	}

	/** Recomputed for each core generation. Its first page read may need to reopen this manager. */
	launchFacts() {
		const { command, args, env, omp } = this.#launch;
		return omp
			? { id: this.#id, command, args, env: { ...core().envSinceStart(), ...env }, omp }
			: { id: this.#id, command, args, env: { ...process.env, ...env } };
	}

	start(): Promise<void> {
		if (this.#stopping) return this.#stopping;
		const client = core();
		if (this.#opened && this.#opened.generation === client.generation) return this.#opened.promise;
		const open = client.call("stats.start", this.launchFacts());
		const generation = client.generation;
		const promise = open.then(
			() => {},
			error => {
				if (this.#opened?.generation === generation) this.#opened = undefined;
				throw error;
			},
		);
		this.#opened = { generation, promise };
		return promise;
	}

	async fetch(path: string, params?: Record<string, string>): Promise<StatsRead> {
		await this.start();
		if (this.#stopping) return { ready: false, exhausted: true };
		try {
			const answer = await core().call<StatsRead>(
				"stats.fetch",
				{ id: this.#id, path, params },
				{ generation: this.#opened?.generation },
			);
			return answer.result;
		} catch (error) {
			if (error instanceof CoreError && isIpcErrorCode(error.code)) throw codedError(error.code, error.message);
			throw error;
		}
	}

	kill(): Promise<void> {
		if (this.#stopping) return this.#stopping;
		// A configured dashboard may have been reopened by a page in the current core.
		const generation = core().generation;
		this.#stopping = generation
			? core()
					.call("stats.stop", { id: this.#id }, { generation })
					.then(() => {})
			: Promise.resolve();
		return this.#stopping;
	}
}
