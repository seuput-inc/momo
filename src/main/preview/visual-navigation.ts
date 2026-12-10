import { hub, sharedInstance } from "../core/hub";

const instance = sharedInstance("visualNavigation");

/** The core returns null for a refused destination, an empty object for a blank document, or the visual's version digits. */
export function visualDestination(shown: string | null, url: string) {
	try {
		return hub().callOnce<{ version?: string } | null>(instance, "destination", { shown, url });
	} catch {
		// A page must have the core's decision before its synchronous navigation event returns.
		return null;
	}
}
