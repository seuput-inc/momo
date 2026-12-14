/**
 * The web page's install guidance, install prompt and service worker update watcher.
 */
import {
	type InstallEnvironment,
	type InstallEventTarget,
	type InstallGuidance,
	InstallPrompt,
	installGuidance,
} from "./install";
import type { UpdateWatcher } from "./sw-update";

export interface WebPwa {
	install: InstallPrompt;
	/** Where the page runs (iOS or not, installed or in a tab). */
	environment(): InstallEnvironment;
	/** What to offer for installing right now. */
	guidance(): InstallGuidance;
	/** The update watcher once the service worker is registered; null without one. */
	update: UpdateWatcher | null;
}

let pwa: WebPwa | null = null;

export function setWebPwa(next: WebPwa): void {
	pwa = next;
}

/** The page's PWA services; null in the desktop app. */
export function webPwa(): WebPwa | null {
	return pwa;
}

/** Where this browser runs, from the real globals. */
export function browserInstallEnvironment(): InstallEnvironment {
	const iosStandalone = "standalone" in navigator && navigator.standalone === true;
	return {
		userAgent: navigator.userAgent,
		platform: navigator.platform,
		maxTouchPoints: navigator.maxTouchPoints,
		standalone: window.matchMedia("(display-mode: standalone)").matches || iosStandalone,
	};
}

export function createBrowserPwa(): WebPwa {
	const environment = browserInstallEnvironment;
	const install = new InstallPrompt(window as unknown as InstallEventTarget);
	return {
		install,
		environment,
		guidance: () =>
			installGuidance(environment(), { promptAvailable: install.available, installed: install.installed }),
		update: null,
	};
}
