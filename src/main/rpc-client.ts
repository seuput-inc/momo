/**
 * Main's facade over a tab's omp commands: `command()` is the single send path every main-process caller uses
 * (renderer passthrough, idle-session commands, health checks). Commands with a GUI-side handler (src/main/local) are
 * answered in-process and never reach omp; everything else, and `stock()` always, goes to omp through the tab's lane in
 * the core (`SidecarManager`'s `send`: a `sidecar.command` request whose answer is an event, in order with the frames).
 */
import { codedError } from "../shared/ipc-error-codes";
import type { RpcCommand, RpcResponse } from "../shared/rpc-types";

/** How long a command may take before the caller gets `RPC timeout`. */
const DEFAULT_TIMEOUT_MS = 8_000;

/** A command that got no answer in time: its outcome is unknown (omp may still have run it). */
export class RpcTimeoutError extends Error {
	constructor(timeoutMs: number, type: string) {
		super(`RPC timeout (${timeoutMs}ms): ${type}`);
		this.name = "RpcTimeoutError";
	}
}

let nextWireRequestId = 0;

/** Allocate a process-wide unique wire RPC request id (`gui-m-N`), disjoint from lane-internal `gui-N` ids. */
export function nextRpcRequestId(): string {
	return `gui-m-${++nextWireRequestId}`;
}

/** Reuse a caller-allocated wire RPC request id (`gui-m-*`) when present, else allocate a fresh one. */
export function wireRpcRequestId(existing?: unknown): string {
	return typeof existing === "string" && existing.startsWith("gui-m-") ? existing : nextRpcRequestId();
}

/** Per-request two-phase guard for an in-flight prompt submission (preparing -> dispatched -> settled/cancelled). */
export interface PendingStartGuard {
	/** Mark the prompt as dispatched to omp with its wire RPC request id (drops immediately if a foreground turn is already active). */
	dispatch(requestId?: string): void;
	/** Release only this request's pending start token (no-op on RPC timeout after dispatch). */
	cancel(error?: unknown): void;
}

/** True when a prompt/follow_up/steer response failed or settled locally without starting an agent turn. */
export function promptDidNotInvokeAgent(response: RpcResponse): boolean {
	if (!response.success) return true;
	const data: unknown = response.data;
	return data !== null && typeof data === "object" && "agentInvoked" in data && data.agentInvoked === false;
}

export interface RpcClientOptions {
	/**
	 * Sends a stock command to omp and resolves with its response; `Number.POSITIVE_INFINITY`: no deadline. `signal`
	 * calls the request off when its caller stopped waiting (the lane drops it, as on a timeout).
	 */
	send: (command: RpcCommand, timeoutMs: number, signal?: AbortSignal) => Promise<RpcResponse>;
	timeout?: number;
	/** Answers a GUI-side command, or returns undefined to forward it to omp. */
	local?: (
		command: RpcCommand & { id: string },
		timeoutMs?: number,
	) => Promise<RpcResponse> | { response: Promise<RpcResponse>; cancel: () => void } | undefined;
}

export class RpcClient {
	#nextId = 0;
	#retired = false;
	readonly #send: RpcClientOptions["send"];
	readonly #timeout: number;
	readonly #local: RpcClientOptions["local"];

	constructor(options: RpcClientOptions) {
		this.#send = options.send;
		this.#timeout = options.timeout ?? DEFAULT_TIMEOUT_MS;
		this.#local = options.local;
	}

	/**
	 * Send a command (GUI-side handler first) and await its correlated response. Optional per-call timeout;
	 * `Number.POSITIVE_INFINITY`: no deadline, for a GUI-side handler as for omp. `signal` reaches a stock command, and
	 * calls a cancellable GUI-side handler off as its timeout does (a paired caller gone during ✨: no late title).
	 */
	command(cmd: RpcCommand, timeoutMs?: number, signal?: AbortSignal): Promise<RpcResponse> {
		// Always a fresh id: renderer-chosen ids are only unique per window, except caller-allocated wire `gui-m-*` ids.
		const id = typeof cmd.id === "string" && cmd.id.startsWith("gui-m-") ? cmd.id : `gui-${++this.#nextId}`;
		const local = this.#local?.({ ...cmd, id }, timeoutMs);
		if (!local) return this.stock(cmd, timeoutMs, signal);
		const timeout = timeoutMs ?? this.#timeout;
		const response = "response" in local ? local.response : local;
		if (signal && "cancel" in local) {
			if (signal.aborted) local.cancel();
			else {
				const cancel = () => local.cancel();
				signal.addEventListener("abort", cancel, { once: true });
				response.then(
					() => signal.removeEventListener("abort", cancel),
					() => signal.removeEventListener("abort", cancel),
				);
			}
		}
		// setTimeout would read Infinity as 1 ms.
		if (!Number.isFinite(timeout)) return response;
		const { promise, resolve, reject } = Promise.withResolvers<RpcResponse>();
		const timer = setTimeout(() => {
			reject(new RpcTimeoutError(timeout, cmd.type));
			if ("cancel" in local) local.cancel();
		}, timeout);
		response.then(resolve, reject).finally(() => clearTimeout(timer));
		return promise;
	}

	/** Send straight to omp, bypassing GUI-side handlers. `Number.POSITIVE_INFINITY`: no deadline (only an answer or the omp's end settles it). */
	async stock(cmd: RpcCommand, timeoutMs?: number, signal?: AbortSignal): Promise<RpcResponse> {
		// The omp this client was made for is gone: a command no longer reaches the tab's next omp.
		if (this.#retired) {
			if (cmd.type === "prompt" || cmd.type === "steer" || cmd.type === "follow_up")
				throw codedError("sidecar_not_connected", "Sidecar disconnected");
			throw new Error("Sidecar disconnected");
		}
		return this.#send(cmd, timeoutMs ?? this.#timeout, signal);
	}

	retire(): void {
		this.#retired = true;
	}
}
