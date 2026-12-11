import { core } from "./core/process";

/** How often a paired computer tells its hosts whether the person is at it. */
export const PRESENCE_REPORT_MS = 30_000;

/** The core consumes these frames before subsequent phone notices on the same connection. */
export class DesktopPresence {
	readonly #userData: string;
	constructor(userData: string) {
		this.#userData = userData;
	}

	report(deviceId: string, away: boolean): void {
		this.#update(deviceId, away);
	}
	forget(deviceId: string): void {
		if (core().generation) this.#update(deviceId);
	}

	#update(deviceId: string, away?: boolean): void {
		try {
			core().push("push.presence", { userData: this.#userData, deviceId, away });
		} catch {
			// No core can admit notices during shutdown or restart backoff. The next report refreshes presence.
		}
	}
}
