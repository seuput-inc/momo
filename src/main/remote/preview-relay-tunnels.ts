/**
 * Agent browsing for a paired device's Preview page (`host.previewRelay.*`, app-protocol.ts). The tab's omp runs on this
 * computer, so stock's browser relay (`browser_relay_start`) listens on THIS computer's loopback, out of the device's
 * reach. The device's page is the one the agent drives, so the relay's extension socket is carried over the link: this
 * file remembers what each tab's bridge answered and dials exactly that, never an address a device names. The socket
 * itself is the core's (`remotebytes/relay.rs`); which tab holds which socket, and for which link connection, stays
 * here, because `RemoteHostServices` reads it in the same tick (`has`, `dropConnection`).
 */
import { codedError } from "../../shared/ipc-error-codes";
import { relayExtensionUrl } from "../preview/agent-relay";
import { CoreRelaySocket } from "../preview/relay-socket";
import type { PreviewRelayEvent } from "./app-protocol";

interface Tunnel {
	/** The relay's extension endpoint (`ws://127.0.0.1:<port>/ext?token=…`), as the tab's own bridge answered it. */
	target: string;
	/** The core's socket to it, while one is open or opening. */
	socket?: CoreRelaySocket;
	/** The link connection the open socket's frames go to. */
	owner?: object;
}

/** Sends an event to the connection that opened the tunnel; false when it did not go out (a frame over the cap). */
export type RelayPush = (event: PreviewRelayEvent) => boolean;

export class PreviewRelayTunnels {
	readonly #tunnels = new Map<string, Tunnel>();

	has(key: string): boolean {
		return this.#tunnels.has(key);
	}

	/** `browser_relay_start` answered `data` on the tab `key`: what its bridge returned is what a later open dials. */
	remember(key: string, data: unknown): void {
		this.close(key);
		const reply = data && typeof data === "object" ? data : {};
		const url = "extensionUrl" in reply ? reply.extensionUrl : "url" in reply ? reply.url : undefined;
		const target =
			typeof url === "string" && "token" in reply && typeof reply.token === "string"
				? relayExtensionUrl(url, reply.token)
				: null;
		if (target) this.#tunnels.set(key, { target });
		else this.#tunnels.delete(key);
	}

	/** The tab's relay stopped, or the tab went: close its socket and forget the endpoint. */
	forget(key: string): void {
		this.close(key);
		this.#tunnels.delete(key);
	}

	/** Dial the remembered relay for the tab `key`; resolves once its socket is open. */
	async open(key: string, rtab: string, owner: object, push: RelayPush): Promise<void> {
		const tunnel = this.#tunnels.get(key);
		if (!tunnel) throw codedError("relay_unavailable", "This tab has no browser relay running");
		this.close(key);
		const socket = new CoreRelaySocket(tunnel.target);
		tunnel.socket = socket;
		tunnel.owner = owner;
		// A frame the link cannot carry would leave the agent waiting for its answer: end the tunnel instead.
		socket.onMessage(data => {
			if (tunnel.socket === socket && !push({ kind: "message", rtab, data })) this.close(key, push, rtab);
		});
		socket.onClose(() => {
			if (tunnel.socket !== socket) return;
			tunnel.socket = tunnel.owner = undefined;
			push({ kind: "close", rtab });
		});
		try {
			await socket.ready;
		} catch {
			if (tunnel.socket === socket) tunnel.socket = tunnel.owner = undefined;
			throw codedError("relay_unavailable", "The browser relay did not answer");
		}
	}

	/** One text frame from the device's extension to the relay. */
	send(key: string, data: string): void {
		const socket = this.#tunnels.get(key)?.socket;
		if (!socket?.isOpen) throw codedError("relay_unavailable", "The browser relay is not open");
		socket.send(data);
	}

	/** Close the open socket (the endpoint stays remembered while the tab's relay runs); `push` tells the device. */
	close(key: string, push?: RelayPush, rtab?: string): void {
		const tunnel = this.#tunnels.get(key);
		const socket = tunnel?.socket;
		if (!tunnel || !socket) return;
		tunnel.socket = tunnel.owner = undefined;
		socket.close();
		if (push && rtab) push({ kind: "close", rtab });
	}

	/** A link connection ended: the keys of the tunnels it held open (closed here, their relays still to stop). */
	dropConnection(owner: object): string[] {
		const dropped: string[] = [];
		for (const [key, tunnel] of this.#tunnels) {
			if (tunnel.owner !== owner || !tunnel.socket) continue;
			this.close(key);
			dropped.push(key);
		}
		return dropped;
	}

	dispose(): void {
		for (const key of [...this.#tunnels.keys()]) this.forget(key);
	}
}
