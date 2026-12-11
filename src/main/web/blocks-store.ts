/**
 * Devices the user blocked: `<userData>/web-blocked.json` (mode 0600), kept by the core
 * (`native/momo/crates/remote/src/web/store.rs`) where the web edge checks every visitor against it. A device
 * connects on its own the first time it opens the page, so forgetting its record would let the next visit make a
 * new one; a block is what keeps it out. It keys on the device's Tailscale node (`tailscale whois`' stable ID),
 * never on the login, since one login has many devices. Serve may give no node identity (whois missing or failing):
 * the device is then blocked by its login, which blocks every device of that login, and Settings says so.
 *
 * The synchronous hub reads and edits that same book for computer sharing and desktop Settings.
 */
import type { WebBlockedInfo, WebBlockScope } from "../../shared/mobile-web";
import { hub, sharedInstance } from "../core/hub";
import { acquireChannel, releaseChannel, type StoresChannel } from "./web-stores-client";

const blocks = sharedInstance("webBlocks");

/** Who a visitor is, as far as serve and whois say. */
export interface Visitor {
	nodeId: string | null;
	login: string | null;
}

/**
 * - an entry: the visitor's node, or its whole login, is blocked;
 * - `unidentified`: the node could not be told, and this login has a blocked node, so it cannot be ruled out;
 * - null: not blocked.
 */
export type BlockVerdict = WebBlockedInfo | "unidentified" | null;

export class WebBlocks {
	readonly #channel: StoresChannel;
	readonly #now: () => number;

	constructor(userData: string, now: () => number = Date.now) {
		this.#channel = acquireChannel(userData);
		this.#now = now;
	}

	/** Resolves once the core's list is in. */
	ready(): Promise<void> {
		return this.#channel.ready();
	}

	/** Resolves once every change made so far is on disk. */
	flush(): Promise<void> {
		return this.#channel.flush();
	}

	/** Lets go of the core's list; the copy goes with the last holder. */
	close(): void {
		releaseChannel(this.#channel);
	}

	onChanged(listener: () => void): () => void {
		this.#channel.blocksListeners.add(listener);
		return () => this.#channel.blocksListeners.delete(listener);
	}

	#call<T>(method: string, args: object = {}): T {
		return hub().callOnce<T>(blocks, method, { userData: this.#channel.userData, ...args });
	}

	list(): WebBlockedInfo[] {
		return this.#call("list");
	}

	add(input: { scope: WebBlockScope; key: string; name: string; tailscaleLogin: string | null }): WebBlockedInfo {
		const entry = this.#call<WebBlockedInfo>("add", { ...input, now: this.#now() });
		this.#changed();
		return entry;
	}

	remove(id: string): boolean {
		const removed = this.#call<boolean>("remove", { id });
		if (removed) this.#changed();
		return removed;
	}

	check(visitor: Visitor): BlockVerdict {
		return this.#call("check", visitor);
	}

	get active(): boolean {
		return this.#call("active");
	}

	#changed(): void {
		for (const listener of [...this.#channel.blocksListeners]) listener();
	}
}
