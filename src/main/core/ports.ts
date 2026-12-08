/**
 * Main's side of a port (`crates/base/src/ports.rs`): how a subsystem that moved into momo-core reaches what main
 * still owns. The core asks with the event `port` and main answers with `ports.answer`; main's state, what the
 * TypeScript read synchronously, is a snapshot main pushes the moment it observes a change (`push()`) and also hands
 * with every answer, so a step in the core that resumes after an ask reads main as it was when main answered.
 *
 * The subsystem opens its own object in the core naming this port's `id` and its first `snapshot()`; `held` settles
 * once the port closed in order and rejects when the core that held it ended.
 */
import { CoreError, type CoreProcess, core } from "./process";

/** What the core may ask of main on one port: each handler's value (awaited) is the answer; a throw fails the ask. */
export type PortHandlers = Record<string, (args: never) => unknown>;

interface PortEvent {
	port: number;
	ask?: number;
	method: string;
	args?: unknown;
}

/** One number for every port this main opens, never reused, so a restarted core never meets an old one. */
let nextPort = 0;
/** A request that holds a port open to notice a dead core: renewed before node's longest timer expires. */
const HOLD_MS = 2 ** 31 - 1;

function codeOf(error: unknown): string | undefined {
	const code = (error as { code?: unknown } | null)?.code;
	return typeof code === "string" ? code : undefined;
}

function isBinRef(value: object): value is { $binRef: [number, number] } {
	const keys = Object.keys(value);
	if (keys.length !== 1 || keys[0] !== "$binRef") return false;
	const ref = (value as { $binRef: unknown }).$binRef;
	return (
		Array.isArray(ref) &&
		ref.length === 2 &&
		typeof ref[0] === "number" &&
		typeof ref[1] === "number" &&
		Number.isSafeInteger(ref[0]) &&
		Number.isSafeInteger(ref[1]) &&
		ref[0] >= 0 &&
		ref[1] >= 0
	);
}

function hasBinary(value: unknown): boolean {
	if (value === null || typeof value !== "object") return false;
	if (value instanceof Uint8Array || value instanceof ArrayBuffer) return true;
	if (Array.isArray(value)) return value.some(hasBinary);
	if (value instanceof Date) return false;
	for (const inner of Object.values(value)) {
		if (hasBinary(inner)) return true;
	}
	return false;
}

/**
 * Replaces every `Uint8Array` / `ArrayBuffer` leaf with `{"$binRef": [offset, length]}` and packs the raw bytes into
 * one contiguous `Uint8Array` for the core wire's `bin` tail. Returns `{ value, bin: undefined }` untouched with zero
 * allocation when `value` carries no binary data.
 */
export function packBinRefs(value: unknown): { value: unknown; bin: Uint8Array | undefined } {
	if (!hasBinary(value)) return { value, bin: undefined };
	const chunks: Uint8Array[] = [];
	let total = 0;
	const walk = (item: unknown): unknown => {
		if (item === null || typeof item !== "object") return item;
		if (item instanceof ArrayBuffer) {
			const view = new Uint8Array(item);
			const offset = total;
			total += view.byteLength;
			chunks.push(view);
			return { $binRef: [offset, view.byteLength] };
		}
		if (item instanceof Uint8Array) {
			const offset = total;
			total += item.byteLength;
			chunks.push(item);
			return { $binRef: [offset, item.byteLength] };
		}
		if (Array.isArray(item)) return item.map(walk);
		if (item instanceof Date) return item;
		const out: Record<string, unknown> = {};
		for (const [key, inner] of Object.entries(item)) out[key] = walk(inner);
		return out;
	};
	const packed = walk(value);
	if (chunks.length === 1) {
		const only = chunks[0] as Uint8Array;
		return {
			value: packed,
			bin:
				only.byteOffset === 0 && only.byteLength === only.buffer.byteLength
					? new Uint8Array(only.buffer)
					: only.slice(),
		};
	}
	const bin = new Uint8Array(total);
	let offset = 0;
	for (const chunk of chunks) {
		bin.set(chunk, offset);
		offset += chunk.byteLength;
	}
	return { value: packed, bin };
}

/**
 * Expands every `{"$binRef": [offset, length]}` leaf against a `port` event's raw `bin` tail into exact `Uint8Array`
 * instances. Only called when the wire frame carried a `bin` tail.
 */
export function unpackBinRefs(value: unknown, bin: Uint8Array): unknown {
	if (value === null || typeof value !== "object") return value;
	if (Array.isArray(value)) return value.map(item => unpackBinRefs(item, bin));
	if (isBinRef(value)) {
		const [offset, length] = value.$binRef;
		if (offset + length <= bin.byteLength) {
			return bin.slice(offset, offset + length);
		}
		return value;
	}
	const out: Record<string, unknown> = {};
	for (const [key, inner] of Object.entries(value)) out[key] = unpackBinRefs(inner, bin);
	return out;
}

export class CorePort<S = unknown> {
	readonly id = ++nextPort;
	readonly #process: CoreProcess;
	readonly #handlers: PortHandlers;
	readonly #snapshot: (() => S) | undefined;
	readonly #unsubscribe: () => void;
	#seq = 0;
	#closed = false;

	constructor(handlers: PortHandlers, snapshot?: () => S, process: CoreProcess = core()) {
		this.#process = process;
		this.#handlers = handlers;
		this.#snapshot = snapshot;
		this.#unsubscribe = process.on("port", (data, bin, generation) =>
			this.#receive(data as PortEvent, bin, generation),
		);
	}

	/** The state as main sees it now, numbered: what the subsystem's open request carries first. */
	first(): { seq: number; state: S | null } {
		return { seq: ++this.#seq, state: this.#snapshot ? this.#snapshot() : null };
	}

	/** Main observed a change: the core reads it from now on. */
	push(): void {
		if (this.#closed || !this.#snapshot) return;
		const seq = ++this.#seq;
		this.#process.call("ports.push", { port: this.id, seq, state: this.#snapshot() }).catch(() => {});
	}

	/** Settles once the port closed in order; rejects with the core's error when the core ended first. */
	async held(): Promise<void> {
		for (;;) {
			try {
				await this.#process.call("ports.held", { port: this.id }, { timeoutMs: HOLD_MS });
				return;
			} catch (error) {
				if (error instanceof CoreError && error.code === "timeout" && !this.#closed) continue;
				throw error;
			}
		}
	}

	/** Closes the port: what the core still waits on fails, and nothing more reaches the handlers. */
	close(): void {
		if (this.#closed) return;
		this.#closed = true;
		this.#unsubscribe();
		this.#process.call("ports.close", { port: this.id }).catch(() => {});
	}

	#receive(event: PortEvent, bin: Uint8Array | null, generation: number): void {
		if (event.port !== this.id || this.#closed) return;
		const { ask, method } = event;
		let value: unknown;
		try {
			const handler = method === "state" ? undefined : this.#handlers[method];
			if (method !== "state" && !handler)
				throw new CoreError("no_port_method", `main has no ${method} on this port`);
			const args = bin === null ? event.args : unpackBinRefs(event.args, bin);
			value = handler ? (handler as (args: unknown) => unknown)(args) : null;
		} catch (error) {
			if (ask !== undefined) this.#fail(ask, generation, error);
			return;
		}
		if (ask === undefined) {
			Promise.resolve(value).catch(() => {});
			return;
		}
		Promise.resolve(value).then(
			resolved => this.#answer(ask, generation, { ok: true, value: resolved ?? null }),
			error => this.#fail(ask, generation, error),
		);
	}

	#fail(ask: number, generation: number, error: unknown): void {
		const code = codeOf(error);
		this.#answer(ask, generation, {
			ok: false,
			message: error instanceof Error ? error.message : String(error),
			...(code ? { code } : {}),
		});
	}

	/** Only the core that asked hears it: the next core numbers its asks from 1 again. */
	#answer(ask: number, generation: number, body: Record<string, unknown>): void {
		if (this.#closed) return;
		let payload = body;
		let bin: Uint8Array | undefined;
		if (body.ok === true) {
			const packed = packBinRefs(body.value);
			if (packed.bin !== undefined) {
				payload = { ...body, value: packed.value };
				bin = packed.bin;
			}
		}
		const state = this.#snapshot ? { seq: ++this.#seq, state: this.#snapshot() } : {};
		this.#process
			.call("ports.answer", { port: this.id, ask, ...payload, ...state }, { generation, ...(bin ? { bin } : {}) })
			.catch(() => {});
	}
}
