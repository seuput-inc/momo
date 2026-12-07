/**
 * One notebook view's kernel, without React (unit 5, F03; Orca's `ipynb-kernel-session.ts` and
 * `ipynb-kernel-runs.ts`, MIT): lazy start on first run, FIFO execution, long-poll frames,
 * interrupt/restart, and stop on close.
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
	detail?: string;
	failure?: NotebookFailure;
	running: string | null;
	queued: string[];
	lost: boolean;
}

export interface KernelSessionDeps {
	request(operation: NotebookOperation): Promise<NotebookResult>;
	changed(view: KernelView): void;
	started(key: string): void;
	output(key: string, frame: NotebookFrame): void;
	done(key: string, count: number | null, status: string): void;
	sleep?: (ms: number) => Promise<void>;
}

const POLL_WAIT_MS = 1000;
const RETRY_MS = 1000;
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
	get #active(): boolean {
		return this.#view.status === "starting" || this.#view.status === "ready";
	}

	#set(change: Partial<KernelView>): void {
		this.#view = { ...this.#view, ...change };
		this.#deps.changed(this.#view);
	}

	#release(id: string): void {
		void this.#deps.request({ action: "stop", id }).catch(() => {});
	}

	#abortQueue(extra?: string | null, extraUpdate?: Partial<KernelView>): void {
		const unrun = this.#queue.map(entry => entry.key);
		if (extra) unrun.push(extra);
		this.#queue = [];
		this.#set({ queued: [], ...extraUpdate });
		for (const key of unrun) this.#deps.done(key, null, "aborted");
	}

	/** Runs `code` as cell `key`, after the cells already waiting; the first run starts the kernel. */
	run(key: string, code: string): void {
		if (this.#closed) return;
		this.#queue = [...this.#queue.filter(entry => entry.key !== key), { key, code }];
		this.#set({ queued: this.#queue.map(entry => entry.key) });
		if (!this.#active) void this.start();
		else void this.#pump();
	}

	async start(): Promise<void> {
		if (this.#closed || this.#active) return;
		const generation = ++this.#generation;
		this.#after = 0;
		this.#runs.clear();
		this.#set({ status: "starting", detail: undefined, failure: undefined, running: null, lost: false });
		const started = await this.#deps.request({ action: "start", path: this.#path });
		if (generation !== this.#generation || this.#closed) {
			if (started.ok && started.id) this.#release(started.id);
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

	#abandon(status: KernelStatus, result?: NotebookResult): void {
		this.#id = null;
		this.#abortQueue(this.#view.running, {
			status,
			running: null,
			...(result && !result.ok ? { failure: result.code, detail: result.error } : {}),
		});
	}

	async #poll(generation: number, id: string): Promise<void> {
		let failures = 0;
		while (!this.#closed && generation === this.#generation) {
			const answer = await this.#deps.request({ action: "poll", id, after: this.#after, waitMs: POLL_WAIT_MS });
			if (this.#closed || generation !== this.#generation) return;
			if (!answer.ok) {
				if (answer.code === "not_found" || ++failures >= MAX_POLL_FAILURES) {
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

	#frame(frame: NotebookFrame): void {
		const key = this.#runs.get(frame.run);
		if (!key) return;
		if (frame.type !== "done") return this.#deps.output(key, frame);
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
		this.#set({ queued: this.#queue.map(entry => entry.key), running: next.key });
		this.#deps.started(next.key);
		const sent = await this.#deps.request({ action: "execute", id, run, code: next.code });
		if (!sent.ok) {
			this.#runs.delete(run);
			this.#set({ running: null, failure: sent.code, detail: sent.error });
			this.#deps.done(next.key, null, "failed");
			void this.#pump();
		}
	}

	interrupt(): void {
		this.#abortQueue();
		if (this.#id && this.#view.running) void this.#deps.request({ action: "interrupt", id: this.#id });
	}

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

	close(): void {
		if (this.#closed) return;
		void this.stop();
		this.#closed = true;
	}
}
