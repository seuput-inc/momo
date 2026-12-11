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
		core().push("push.presence", { userData: this.#userData, deviceId, away });
	}
	forget(deviceId: string): void {
		core().push("push.presence", { userData: this.#userData, deviceId });
	}
}
