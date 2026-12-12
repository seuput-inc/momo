/**
 * A text-frame socket to stock's browser relay. The shell's agent on a Preview page (`tauri-shell/src/preview/tabs/
 * agent.rs`) dials a tab on this computer through the core itself; main keeps the two sockets the paired link needs: a
 * paired host tab's relay over the link (`LinkRelaySocket`, remote/link-relay-socket.ts, which `preview/tabs.ts` carries
 * for the shell), and the host end of a device's tunnel, which dials the core's socket here (`CoreRelaySocket`,
 * remote/preview-relay-tunnels.ts). The socket itself, its handshake, frame limit and end, is the core's
 * (`remotebytes/relay.rs`); this only routes its events by number.
 */
import { core } from "../core/process";

export interface RelaySocket {
	/** Resolves once frames may be sent; rejects when the relay cannot be reached or closes first. */
	readonly ready: Promise<void>;
	readonly isOpen: boolean;
	send(data: string): void;
	close(): void;
	onMessage(listener: (data: string) => void): void;
	/** `lost`: the paired link dropped under it (the relay itself may still run); false for any other end. */
	onClose(listener: (lost: boolean) => void): void;
}

/** What the core says of an open socket: a frame the relay sent, or the socket's end. */
type CoreEvent = { kind: "message"; data: string } | { kind: "close" };

const sockets = new Map<number, (event: CoreEvent) => void>();
let nextSocket = 0;
let routed = false;

function route(): void {
	if (routed) return;
	routed = true;
	core().on("remotebytes.relay", data => {
		const { socket, ...event } = data as { socket: number } & CoreEvent;
		sockets.get(socket)?.(event);
	});
}

/** The core's socket to a relay endpoint this computer vetted (`relayExtensionUrl`), never one a device names. */
export class CoreRelaySocket implements RelaySocket {
	readonly ready: Promise<void>;
	readonly id = ++nextSocket;
	readonly #opened = Promise.withResolvers<void>();
	/** Stops the core's open while it dials: the core names no socket before it answers, so a close cannot reach it. */
	readonly #opening = new AbortController();
	readonly #messageListeners: Array<(data: string) => void> = [];
	readonly #closeListeners: Array<(lost: boolean) => void> = [];
	/** What the core says before its open is answered waits for it, as a WebSocket's events wait for its `open`. */
	#early: CoreEvent[] | null = [];
	#open = false;
	#closed = false;

	constructor(target: string) {
		// Nobody may be awaiting `ready` when it rejects (the socket closes before the owner's await returns).
		this.ready = this.#opened.promise;
		this.ready.catch(() => {});
		route();
		sockets.set(this.id, event => (this.#early ? this.#early.push(event) : this.#receive(event)));
		core()
			.call("remotebytes.relayOpen", { socket: this.id, target }, { signal: this.#opening.signal })
			.then(
				() => {
					// Closed while the core's answer was on its way: the socket it opened ends here.
					if (this.#closed) return core().push("remotebytes.relayClose", { socket: this.id });
					this.#open = true;
					this.#opened.resolve();
					for (const event of this.#early?.splice(0) ?? []) this.#receive(event);
					this.#early = null;
				},
				() => this.#end(new Error("The browser relay did not answer")),
			);
	}

	get isOpen(): boolean {
		return this.#open;
	}

	send(data: string): void {
		if (!this.#open) throw new Error("The browser relay is not open");
		core().push("remotebytes.relaySend", { socket: this.id, data });
	}

	close(): void {
		if (this.#closed) return;
		if (this.#open) core().push("remotebytes.relayClose", { socket: this.id });
		else this.#opening.abort();
		this.#end(new Error("The browser relay closed"));
	}

	onMessage(listener: (data: string) => void): void {
		this.#messageListeners.push(listener);
	}

	onClose(listener: (lost: boolean) => void): void {
		this.#closeListeners.push(listener);
	}

	#receive(event: CoreEvent): void {
		if (this.#closed) return;
		if (event.kind === "message") for (const listener of this.#messageListeners) listener(event.data);
		else this.#end(new Error("The browser relay closed"));
	}

	#end(reason: Error): void {
		if (this.#closed) return;
		this.#closed = true;
		this.#open = false;
		sockets.delete(this.id);
		this.#opened.reject(reason);
		for (const listener of this.#closeListeners) listener(false);
	}
}
