/**
 * Agent browsing for a paired device's Preview page (`host.previewRelay.*`, app-protocol.ts). The tab's omp runs on this
 * computer, so stock's browser relay (`browser_relay_start`) listens on THIS computer's loopback, out of the device's
 * reach. The device's page is the one the agent drives, so the relay's extension socket is carried over the link.
 *
 * The core holds it all (`remotebytes/relay.rs`, native-rust ledger R-H fourth unit): which tab's relay is where, the
 * socket, and which device link its frames go to; the relay's frames go from the core straight onto that link, and a
 * frame past the link's cap ends the tunnel there. This is its client for one host: it hands over what each tab's
 * bridge answered (vetted here, `relayExtensionUrl`, never an address a device names) and the device's requests by
 * the tab's key, and hears which tabs' tunnels a link's end dropped, so their relays stop.
 */
import { codedError, type IpcErrorCode } from "../../shared/ipc-error-codes";
import { CoreError, core } from "../core/process";
import { relayExtensionUrl } from "../preview/agent-relay";

/** Each host's number in the core's table (a test runs several hosts in one process). */
let nextScope = 0;
const dropListeners = new Map<number, (key: string) => void>();
let routed = false;

function route(): void {
	if (routed) return;
	routed = true;
	core().on("remotebytes.tunnelDropped", data => {
		const { scope, key } = data as { scope: number; key: string };
		dropListeners.get(scope)?.(key);
	});
}

/** The core's refusal as the device reads it (`[relay_unavailable] …`). */
function refusal(error: unknown): Error {
	if (error instanceof CoreError && error.code === "relay_unavailable")
		return codedError(error.code as IpcErrorCode, error.message);
	return error instanceof Error ? error : new Error(String(error));
}

export class PreviewRelayTunnels {
	readonly #scope = ++nextScope;

	/** `dropped` runs for each tab whose open tunnel ended with its link (closed by the core, its relay still to stop). */
	constructor(dropped: (key: string) => void) {
		route();
		dropListeners.set(this.#scope, dropped);
	}

	/** `browser_relay_start` answered `data` on the tab `key`: what its bridge returned is what a later open dials. */
	remember(key: string, data: unknown): void {
		const reply = data && typeof data === "object" ? data : {};
		const url = "extensionUrl" in reply ? reply.extensionUrl : "url" in reply ? reply.url : undefined;
		const target =
			typeof url === "string" && "token" in reply && typeof reply.token === "string"
				? relayExtensionUrl(url, reply.token)
				: null;
		core().push("remotebytes.tunnelRemember", { scope: this.#scope, key, target });
	}

	/** The tab's relay stopped, or the tab went: close its socket and forget the endpoint; true when one was remembered. */
	async forget(key: string): Promise<boolean> {
		const answer = await core()
			.call<{ had: boolean }>("remotebytes.tunnelForget", { scope: this.#scope, key })
			.catch(() => null);
		return answer?.result.had === true;
	}

	/** Dial the remembered relay for the tab `key`; its frames go to the device's `link`. Resolves once its socket is open. */
	async open(key: string, rtab: string, link: number | undefined, signal?: AbortSignal): Promise<void> {
		if (link === undefined) throw codedError("relay_unavailable", "The browser relay did not answer");
		await core()
			.call("remotebytes.tunnelOpen", { scope: this.#scope, key, link, rtab }, { signal })
			.catch((error: unknown) => {
				throw refusal(error);
			});
	}

	/** One text frame from the device's extension to the relay, in the order the device sent them. */
	async send(key: string, data: string): Promise<void> {
		await core()
			.call("remotebytes.tunnelSend", { scope: this.#scope, key, data })
			.catch((error: unknown) => {
				throw refusal(error);
			});
	}

	/** The device closed its end (the endpoint stays remembered while the tab's relay runs). */
	close(key: string): void {
		core().push("remotebytes.tunnelClose", { scope: this.#scope, key });
	}

	/** Every tunnel of this host ends and is forgotten (the host keeps serving: a later remember starts again). */
	dispose(): void {
		core().push("remotebytes.tunnelDispose", { scope: this.#scope });
	}
}
