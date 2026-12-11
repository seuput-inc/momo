/**
 * Main's side of the control socket in momo-core. The core owns the listener, auth, framing, events and waits;
 * this answers only what needs the agent-control service (`ControlBackend`). Asks arrive as `control` events, and
 * replies and pool activity go back as numbered `control.push` requests: the number keeps their order across the
 * core's concurrent request tasks.
 */
import { homedir } from "node:os";
import { CoreError, core } from "../core/process";
import type { ControlBackend, OutsideCaller } from "./backend";
import type { ControlEndpoint } from "./endpoint";
import { forgetControlEnv } from "./env";

export interface ControlTuning {
	helloTimeoutMs?: number;
	maxConnections?: number;
	maxInFlight?: number;
	pollMs?: number;
	startWaitMs?: number;
	eventCapacity?: number;
	eventPollMs?: number;
}

export interface ControlServerOptions extends Pick<ControlTuning, "helloTimeoutMs" | "maxConnections" | "maxInFlight"> {
	token?: string;
	backend: ControlBackend;
	tuning?: ControlTuning;
	log?: (line: string) => void;
}

type Ask = { server: number } & (
	| { kind: "run"; call: number; caller: OutsideCaller; tool: string; args?: unknown }
	| { kind: "resolve"; call: number; caller: OutsideCaller; name: string }
	| { kind: "terminals"; call: number; caller: OutsideCaller; query?: unknown }
	| { kind: "lookup"; call: number; caller: OutsideCaller; name?: string }
	| { kind: "release"; caller: OutsideCaller }
	| { kind: "watch"; on: boolean }
	| { kind: "poll" }
);

type Push =
	| { kind: "reply"; call: number; began?: number; ok: true; value: unknown }
	| { kind: "reply"; call: number; began?: number; ok: false; message: string }
	| {
			kind: "activity";
			activity: { type: string; tabId: string; requestId?: string; text?: string; stopReason?: string };
	  }
	| { kind: "mail"; to: string; text: string }
	| { kind: "views" };

let nextServer = 0;
let nextIncarnation = 0;
export class ControlServer {
	readonly number = ++nextServer;
	readonly #options: ControlServerOptions;
	readonly #callers = new Map<string, OutsideCaller>();
	#sequence = 0;
	#generation = 0;
	#detach: (() => void) | undefined;
	#unwatch: (() => void) | undefined;
	#closed = false;
	#hold: AbortController | undefined;
	#opening: Promise<void> | undefined;

	constructor(options: ControlServerOptions) {
		this.#options = options;
	}

	listen(path: string | ControlEndpoint): Promise<void> {
		this.#opening = this.#listen(path);
		return this.#opening;
	}

	async #listen(path: string | ControlEndpoint): Promise<void> {
		this.#detach ??= core().on("control", (data, _bin, generation) => {
			const ask = data as Ask;
			if (generation === this.#generation && ask.server === this.number) this.#answer(ask);
		});
		this.#sequence = 0;
		const { tuning, token, helloTimeoutMs, maxConnections, maxInFlight } = this.#options;
		const binding =
			typeof path === "string" ? { path, token } : { endpoint: path, pid: process.pid, uid: process.getuid?.() };
		const listening = core().call("control.listen", {
			server: this.number,
			incarnation: ++nextIncarnation,
			home: homedir(),
			helloTimeoutMs,
			maxConnections,
			maxInFlight,
			...tuning,
			...binding,
		});
		this.#generation = core().generation;
		await listening;
		this.#hold = new AbortController();
		void this.#untilClosed(path, this.#generation, this.#hold.signal);
	}

	async #untilClosed(path: string | ControlEndpoint, generation: number, signal: AbortSignal): Promise<void> {
		try {
			await core().call("control.closed", { server: this.number }, { generation, timeoutMs: Infinity, signal });
		} catch (error) {
			if (this.#closed || (error instanceof CoreError && error.code === "cancelled")) return;
			this.#generation = 0;
			this.#release();
			try {
				await this.listen(path);
			} catch (restartError) {
				forgetControlEnv(this.number);
				this.#options.log?.(
					`Control socket not restarted: ${restartError instanceof Error ? restartError.message : String(restartError)}`,
				);
			}
			return;
		}
		// An orderly close (including stdin EOF on quit) ends this binding.
		forgetControlEnv(this.number);
		this.#generation = 0;
		this.#release();
	}

	#push(push: Push, generation = this.#generation): void {
		if (this.#closed || !generation || generation !== this.#generation || generation !== core().generation) return;
		const tabs = this.#unwatch ? this.#options.backend.snapshots() : undefined;
		if (push.kind === "activity" && push.activity.type === "ask") {
			const { tabId } = push.activity;
			// Keep the lifecycle edge, but not a hidden card's text or request id.
			if (!tabs?.some(tab => tab.tabId === tabId && !tab.hidden))
				push = { kind: "activity", activity: { type: "ask", tabId } };
		}
		// The held `control.closed` is the crash signal. A late push to a listener already closed has nobody to tell.
		void core()
			.call("control.push", { server: this.number, seq: ++this.#sequence, ...push, tabs }, { generation })
			.catch(() => undefined);
	}

	#answer(ask: Ask): void {
		const backend = this.#options.backend;
		const generation = this.#generation;
		switch (ask.kind) {
			case "run":
			case "resolve":
			case "lookup":
			case "terminals": {
				this.#callers.set(ask.caller.id, ask.caller);
				const began = this.#sequence;
				const answer = async (): Promise<unknown> => {
					if (ask.kind === "run") return backend.run(ask.caller, ask.tool, ask.args);
					if (ask.kind === "resolve") return backend.resolve(ask.caller, ask.name);
					if (ask.kind === "lookup") return backend.lookup(ask.caller, ask.name);
					if (!backend.terminals) throw new Error("Terminals cannot be read here.");
					return backend.terminals(ask.caller, ask.query);
				};
				void answer().then(
					value => this.#push({ kind: "reply", call: ask.call, began, ok: true, value }, generation),
					error =>
						this.#push(
							{
								kind: "reply",
								call: ask.call,
								began,
								ok: false,
								message: error instanceof Error ? error.message : String(error),
							},
							generation,
						),
				);
				return;
			}
			case "release":
				backend.release(ask.caller);
				this.#callers.delete(ask.caller.id);
				return;
			case "poll":
				this.#push({ kind: "views" });
				return;
			case "watch": {
				if (!ask.on) {
					this.#unwatch?.();
					this.#unwatch = undefined;
					return;
				}
				if (this.#unwatch) return;
				const stopActivity = backend.observe(activity => {
					const base = { type: activity.type, tabId: activity.tabId };
					this.#push({
						kind: "activity",
						activity:
							activity.type === "ask"
								? { ...base, requestId: activity.requestId, text: activity.text }
								: activity.type === "idle"
									? { ...base, stopReason: activity.outcome?.stopReason }
									: base,
					});
				});
				const stopMail = backend.onOutsideMail((to, text) => this.#push({ kind: "mail", to, text }));
				this.#unwatch = () => {
					stopActivity();
					stopMail();
				};
				// A snapshot at attach, before main can hear any new activity: the event hub's baseline.
				this.#push({ kind: "views" });
				return;
			}
		}
	}

	#release(): void {
		this.#unwatch?.();
		this.#unwatch = undefined;
		for (const caller of this.#callers.values()) this.#options.backend.release(caller);
		this.#callers.clear();
	}

	async close(): Promise<void> {
		if (this.#closed) return;
		this.#closed = true;
		// A close during a pending bind/restart waits for that listener too.
		await this.#opening?.catch(() => undefined);
		this.#hold?.abort();
		try {
			if (this.#generation && this.#generation === core().generation)
				await core().call("control.close", { server: this.number }, { generation: this.#generation });
		} finally {
			forgetControlEnv(this.number);
			this.#generation = 0;
			this.#detach?.();
			this.#release();
		}
	}
}
