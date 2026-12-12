/**
 * Startup compatibility check for the gui-bridge extension. The core's bridgeHealth hub kind owns the per-launch
 * probe claims, warnings, compatibility results and repair decisions. Main calls the live bridge, samples the local
 * sidecars and runs the effects the core returns. A paired host's tab contributes only to warnings on this computer.
 */
import type { BridgeHealthReport, BridgeHealthWarning } from "../shared/ipc-types";
import { hub } from "./core/hub";
import { core } from "./core/process";
import type { BridgeClient } from "./local/types";
import type { RuntimeLogReport } from "./runtime-log-core";

/** What a sidecar reports once its bridge connect settles (SidecarManager `bridge` event). */
export type BridgeConnectResult =
	| { connected: true; ompVersion: string; bridge: Pick<BridgeClient, "request"> }
	| { connected: false; ompVersion: string; error: string };

/** An omp this computer runs (its SidecarManager): counted per version while its process lives. */
export interface LocalOmp {
	readonly processAlive: boolean;
	readonly laneId?: string;
	readonly pid?: number;
}

export interface BridgeHealthOptions {
	/** A gui-runtime.jsonl line (`writeRuntimeLog`). */
	log?: (report: RuntimeLogReport) => void;
	now?: () => number;
}

interface Checkpoint {
	revision: number;
}

interface Checkpointed {
	checkpoint?: Checkpoint;
}

/** Passed back to the core intact. Main reads only whether this probe needs a log timestamp. */
interface Claim {
	record: boolean;
}

type ProbeResult =
	| { kind: "capabilities"; value: unknown }
	| { kind: "unreachable"; reason: string }
	| { kind: "failed" };

interface Effects extends Checkpointed {
	log?: RuntimeLogReport | null;
	repair?: string | null;
	notify?: boolean;
	diagnostic?: string | null;
}

export class BridgeHealth {
	readonly #omps = new Map<LocalOmp, string>();
	readonly #notify: () => void;
	readonly #onIncompatible: (ompVersion: string) => void;
	readonly #log: (report: RuntimeLogReport) => void;
	readonly #now: () => number;
	#id: number | null = null;
	#desktop = false;
	/** Last acknowledged state, passed back unchanged when the core restarts during this app launch. */
	#checkpoint: Checkpoint | null = null;

	constructor(
		notify: () => void,
		onIncompatible: (ompVersion: string) => void = () => {},
		{ log = () => {}, now = Date.now }: BridgeHealthOptions = {},
	) {
		this.#notify = notify;
		this.#onIncompatible = onIncompatible;
		this.#log = log;
		this.#now = now;
	}

	/** Attach the desktop instance at startup and restore its checkpoint after a lost core. */
	bindIpc(): () => void {
		this.#desktop = true;
		const connect = () => {
			try {
				this.#instance();
			} catch (error) {
				console.warn("[bridge-health] could not attach desktop", error);
			}
		};
		connect();
		return core().on("ready", connect);
	}

	/** Settles once the live probe (if claimed) has answered. */
	async observe(result: BridgeConnectResult, local?: LocalOmp): Promise<void> {
		const { ompVersion, connected } = result;
		if (local && !this.#desktop) this.#omps.set(local, ompVersion);
		try {
			const begin = this.#change<(Checkpointed & { claim: Claim }) | null>({
				op: "begin",
				ompVersion,
				connected,
				local: local !== undefined,
				lane: local?.laneId,
				pid: local?.pid,
			});
			if (!begin) return;

			let probe: ProbeResult;
			if (!result.connected) {
				probe = { kind: "unreachable", reason: result.error };
			} else {
				try {
					probe = { kind: "capabilities", value: (await result.bridge.request("capabilities")) ?? null };
				} catch (error) {
					probe = { kind: "failed" };
					console.warn(
						`[bridge-health] capabilities check failed: ${error instanceof Error ? error.message : String(error)}`,
					);
				}
			}
			const effects = this.#change<Effects>({
				op: "finish",
				claim: begin.claim,
				at: begin.claim.record && probe.kind !== "failed" ? this.#now() : 0,
				result: probe,
			});
			if (effects.log) this.#log(effects.log);
			if (effects.repair !== null && effects.repair !== undefined) this.#onIncompatible(effects.repair);
			if (effects.diagnostic) console.warn(`[bridge-health] ${effects.diagnostic}`);
			if (effects.notify) this.#notify();
		} catch (error) {
			console.warn("[bridge-health] could not record bridge status", error);
		}
	}

	/** Whether the probed omp version supports this capability, or null before a probe has answered. */
	supports(ompVersion: string, feature: string): boolean | null {
		return this.#step({ op: "supports", ompVersion, feature });
	}

	report(): BridgeHealthReport {
		return this.#step(() => {
			const running: string[] = [];
			for (const [omp, version] of this.#omps) {
				if (omp.processAlive) running.push(version);
				else this.#omps.delete(omp);
			}
			return { op: "report", running };
		});
	}

	/** Hand every pending warning to the caller (one window), clearing them. */
	take(): BridgeHealthWarning[] {
		return this.#change<Checkpointed & { warnings: BridgeHealthWarning[] }>({ op: "take" }).warnings;
	}

	#step<T>(step: object | (() => object)): T {
		return hub().callOnce<T>(() => this.#instance(), "step", step);
	}

	#change<T extends Checkpointed | null>(step: object): T {
		const reply = this.#step<T>(step);
		// The hub can dispatch another sidecar's bridge event while waiting for this call's answer.
		this.#remember(reply?.checkpoint);
		return reply;
	}

	#remember(checkpoint?: Checkpoint): void {
		if (checkpoint && checkpoint.revision > (this.#checkpoint?.revision ?? 0)) this.#checkpoint = checkpoint;
	}

	#instance(): number {
		if (this.#id !== null) return this.#id;
		const id = hub().nextId();
		this.#id = id;
		try {
			hub().open(
				id,
				"bridgeHealth",
				{ checkpoint: this.#checkpoint, desktop: this.#desktop },
				{
					item: item => {
						if (item.k === "checkpoint") this.#remember(item.checkpoint as Checkpoint);
					},
					ask: q => {
						throw new Error(`bridgeHealth has no question ${q}`);
					},
					lost: () => {
						if (this.#id === id) this.#id = null;
					},
				},
			);
		} catch (error) {
			if (this.#id === id) this.#id = null;
			throw error;
		}
		return id;
	}
}
