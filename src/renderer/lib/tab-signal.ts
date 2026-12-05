import { isSessionDown } from "../../shared/session-summary";
import type { SessionTab } from "../stores/tabs";
import { ATTENTION_LABEL_KEY } from "./attention";

export interface TabSignalPresentation {
	active: boolean;
	color: string;
	labelKey: string;
	running: boolean;
}

/**
 * The tab's `error` is a session another omp still holds: a wait that ends by itself (the tab opens the session once
 * that omp lets go), never a failure. The one rule every surface reads (row, pane header, child rows, work tree, tray).
 */
export function isSessionHeld(tab: { status: string; sessionHeld?: boolean }): boolean {
	return tab.status === "error" && tab.sessionHeld === true;
}

/** The pool also uses `error` while a session waits for a file lock or an account. */
export function isTabFailed(tab: { status: string; sessionHeld?: boolean; needsAccount?: boolean }): boolean {
	return tab.status === "error" && !isSessionHeld(tab) && !tab.needsAccount;
}

/** A tab's signal; any tab-shaped state works (the sidebar's row of a paired device's tab on this computer too). */
export function tabSignalPresentation(
	tab: Pick<
		SessionTab,
		| "status"
		| "compacting"
		| "awaitingInput"
		| "awaitingConnection"
		| "unreadDone"
		| "sessionHeld"
		| "needsAccount"
		| "queued"
	>,
	activeRuntime = false,
): TabSignalPresentation {
	if (tab.needsAccount && (tab.status === "error" || tab.status === "waiting")) {
		return { active: false, color: "var(--sc-text-subtle)", labelKey: "input.connectAccount", running: false };
	}
	const running = tab.status === "running" || tab.compacting === true || activeRuntime;
	// A session blocked on the user outranks "running": it needs the user, not just time.
	if (tab.awaitingInput && !isSessionDown(tab)) {
		const labelKey = ATTENTION_LABEL_KEY[tab.awaitingInput === "approval" ? "approval" : "question"];
		return { active: true, color: "var(--sc-warning)", labelKey, running };
	}
	if (running) {
		return { active: true, color: "var(--sc-accent)", labelKey: "titlebar.status.working", running: true };
	}
	// The turn waits for the internet connection and goes on by itself: shown the whole time, never as an idle tab.
	// The session's own state (down, running) and a question outrank it, as above.
	if (tab.awaitingConnection && !isSessionDown(tab)) {
		return { active: true, color: "var(--sc-warning)", labelKey: "titlebar.status.connectionWait", running: false };
	}
	if (tab.unreadDone) {
		return { active: false, color: "var(--sc-success)", labelKey: "tabs.done", running: false };
	}
	if (tab.status === "ready") {
		return { active: false, color: "var(--sc-text-subtle)", labelKey: "titlebar.status.ready", running: false };
	}
	// Another omp still holds the session: the tab opens it by itself, a wait like connecting, never a failure. A start
	// that waits its turn in the start queue says so.
	if (tab.status === "starting" || isSessionHeld(tab)) {
		const labelKey =
			tab.status !== "starting"
				? "titlebar.status.sessionHeld"
				: tab.queued
					? "titlebar.status.queued"
					: "titlebar.status.connecting";
		return { active: true, color: "var(--sc-warning)", labelKey, running: false };
	}
	// A restored tab whose process has not been spawned yet, or a tab waiting for
	// omp while machine setup installs it. Inert, not a warning: nothing is wrong.
	if (tab.status === "asleep" || tab.status === "waiting") {
		return {
			active: false,
			color: "var(--sc-text-subtle)",
			labelKey: `titlebar.status.${tab.status}`,
			running: false,
		};
	}
	return {
		active: tab.status === "restarting",
		color: tab.status === "error" || tab.status === "exited" ? "var(--sc-danger)" : "var(--sc-warning)",
		labelKey: `titlebar.status.${tab.status}`,
		running: false,
	};
}
