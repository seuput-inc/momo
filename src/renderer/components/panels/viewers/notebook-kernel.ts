/**
 * One notebook view's kernel, without React (unit 5, F03; Orca's `ipynb-kernel-session.ts` and
 * `ipynb-kernel-runs.ts`, MIT): it starts the kernel on the first run, sends the cells one at a time in the order they
 * were asked for, long-polls the frames and hands each to the cell whose run it is, and stops the kernel when the view
 * goes. Interrupt stops the cell running and drops the ones waiting; Restart is a stop and a new kernel.
 */
import type {
	NotebookFailure,
	NotebookFrame,
	NotebookKernelState,
	NotebookOperation,
	NotebookResult,
} from "../../../../shared/notebook-types";

export type KernelStatus = "off" | NotebookKernelState | "unavailable";

export interface KernelView {
	status: KernelStatus;
	python?: string;
	/** Why the kernel ended, or the failure that kept it from starting. */
	detail?: string;
	failure?: NotebookFailure;
	/** The cell running now, and the cells waiting, by key. */
	running: string | null;
	queued: string[];
	/** Frames were dropped (too much output at once). */
	lost: boolean;
}

export interface KernelSessionDeps {
	request(operation: NotebookOperation): Promise<NotebookResult>;
	changed(view: KernelView): void;
	/** A cell's run began: its old outputs go. */
	started(key: string): void;
	output(key: string, frame: NotebookFrame): void;
	/** A cell's run ended: its execution count (null when it never ran) and Jupyter's status. */
	done(key: string, count: number | null, status: string): void;
	/** Waits between polls after a failed one. */
	sleep?: (ms: number) => Promise<void>;
}

const POLL_WAIT_MS = 1000;
const RETRY_MS = 1000;
/** A poll that keeps failing (the app restarting its core) ends the session after this many in a row. */
const MAX_POLL_FAILURES = 5;

export class NotebookKernelSession {
	readonly #deps: KernelSessionDeps;
	readonly #path: string;
	#view: KernelView = { status: "off", running: null, queued: [], lost: false };
	#id: string | null = null;
	#generation = 0;
	#run = 0;
	#after = 0;
	#queue: Array<{ key: string; code: string }> = [];
	#runs = new Map<number, string>();
	#closed = false;

	constructor(deps: KernelSessionDeps, path: string) {
		this.#deps = deps;
		this.#path = path;
	}

	get view(): KernelView {
		return this.#view;
	}

	#set(change: Partial<KernelView>): void {
		this.#view = { ...this.#view, ...change };
		this.#deps.changed(this.#view);
	}

	#syncQueue(): void {
		this.#set({ queued: this.#queue.map(entry => entry.key) });
	}

	/** Runs `code` as cell `key`, after the cells already waiting; the first run starts the kernel. */
	run(key: string, code: string): void {
		if (this.#closed) return;
		this.#queue = [...this.#queue.filter(entry => entry.key !== key), { key, code }];
		this.#syncQueue();
		// Any kernel not starting or running is started again: Python or ipykernel may be there now.
		if (this.#view.status !== "starting" && this.#view.status !== "ready") {
			void this.start();
			return;
		}
		void this.#pump();
	}

	async start(): Promise<void> {
		if (this.#closed || this.#view.status === "starting" || this.#view.status === "ready") return;
		const generation = ++this.#generation;
		this.#after = 0;
		this.#runs.clear();
		this.#set({ status: "starting", detail: undefined, failure: undefined, running: null, lost: false });
		const started = await this.#deps.request({ action: "start", path: this.#path });
		if (generation !== this.#generation || this.#closed) {
			if (started.ok && started.id) void this.#deps.request({ action: "stop", id: started.id });
			return;
		}
		if (!started.ok || !started.id) {
			this.#abandon(started.ok ? "failed" : started.code === "no_python" ? "missing" : "unavailable", started);
			return;
		}
		this.#id = started.id;
		if (started.python) this.#set({ python: started.python });
		void this.#poll(generation, started.id);
	}

	/** The waiting cells end unrun, and the session shows `status`. */
	#abandon(status: KernelStatus, result?: NotebookResult): void {
		const unrun = [...this.#queue.map(entry => entry.key), ...(this.#view.running ? [this.#view.running] : [])];
		this.#queue = [];
		this.#id = null;
		this.#set({
			status,
			running: null,
			queued: [],
			...(result && !result.ok ? { failure: result.code, detail: result.error } : {}),
		});
		for (const key of unrun) this.#deps.done(key, null, "aborted");
	}

	async #poll(generation: number, id: string): Promise<void> {
		let failures = 0;
		while (!this.#closed && generation === this.#generation) {
			const answer = await this.#deps.request({ action: "poll", id, after: this.#after, waitMs: POLL_WAIT_MS });
			if (this.#closed || generation !== this.#generation) return;
			if (!answer.ok) {
				if (answer.code === "not_found" || ++failures >= MAX_POLL_FAILURES) {
					// A kernel the core may still run (the polls failed, not the kernel) is not left behind.
					if (answer.code !== "not_found") this.#release(id);
					this.#abandon("exited", answer);
					return;
				}
				await (this.#deps.sleep ?? (ms => new Promise(resolve => setTimeout(resolve, ms))))(RETRY_MS);
				continue;
			}
			failures = 0;
			if (typeof answer.next === "number") this.#after = answer.next;
			for (const frame of answer.frames ?? []) this.#frame(frame);
			if (answer.lost) this.#set({ lost: true });
			const state = answer.state ?? "starting";
			if (state !== this.#view.status) {
				if (state === "missing" || state === "failed" || state === "exited") {
					// The core keeps an ended kernel's entry until it is stopped: this view frees it now.
					this.#release(id);
					this.#abandon(state);
					this.#set({ detail: answer.detail ?? undefined, python: answer.python ?? this.#view.python });
					return;
				}
				this.#set({ status: state, python: answer.python ?? this.#view.python });
			}
			if (state === "ready") void this.#pump();
		}
	}

	#release(id: string): void {
		this.#deps.request({ action: "stop", id }).catch(() => {});
	}

	#frame(frame: NotebookFrame): void {
		const key = this.#runs.get(frame.run);
		if (!key) return;
		if (frame.type !== "done") {
			this.#deps.output(key, frame);
			return;
		}
		this.#runs.delete(frame.run);
		this.#deps.done(key, frame.execution_count, frame.status);
		if (this.#view.running === key) this.#set({ running: null });
	}

	async #pump(): Promise<void> {
		const id = this.#id;
		if (!id || this.#view.status !== "ready" || this.#view.running) return;
		const next = this.#queue.shift();
		if (!next) return;
		const run = ++this.#run;
		this.#runs.set(run, next.key);
		this.#syncQueue();
		this.#set({ running: next.key });
		this.#deps.started(next.key);
		const sent = await this.#deps.request({ action: "execute", id, run, code: next.code });
		if (!sent.ok) {
			this.#runs.delete(run);
			this.#set({ running: null, failure: sent.code, detail: sent.error });
			this.#deps.done(next.key, null, "failed");
			void this.#pump();
		}
	}

	/** Stops the cell running; the cells waiting are not run. */
	interrupt(): void {
		const unrun = this.#queue.map(entry => entry.key);
		this.#queue = [];
		this.#syncQueue();
		for (const key of unrun) this.#deps.done(key, null, "aborted");
		if (this.#id && this.#view.running) void this.#deps.request({ action: "interrupt", id: this.#id });
	}

	/** Ends the kernel; a later run starts a new one. */
	async stop(): Promise<void> {
		const id = this.#id;
		this.#generation++;
		this.#abandon("off");
		if (id) await this.#deps.request({ action: "stop", id });
	}

	async restart(): Promise<void> {
		await this.stop();
		await this.start();
	}

	/** The view went: the kernel goes with it and nothing more is shown. */
	close(): void {
		if (this.#closed) return;
		void this.stop();
		this.#closed = true;
	}
}
