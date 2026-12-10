/**
 * The "sessions are still working" inventory behind the ⌘Q confirmation and an update restart's ask. The rules are the
 * core's (`native/momo/crates/core/src/pool/rules.rs`: `assess_quit_risk`, `quit_confirmation`), asked over the hub
 * kind `poolRules` (it holds nothing); `app-quit.ts` keeps the dialog and the quit's effects. A Dock click's rule and the
 * last window's close are the shell's (`tauri-shell/src/entry.rs`, `last_close.rs`).
 */

import { hub, sharedInstance } from "./core/hub";

export interface WindowTabFact {
	windowId: number;
	tabId: string;
	/** A run or an automatic compaction is in flight on this tab. */
	inFlight: boolean;
}

export interface QuitRisk {
	workingTabs: number;
	totalTabs: number;
	/** Windows holding at least one working tab — the dialog names the count. */
	workingWindows: number;
}

export interface QuitCheck {
	risk: QuitRisk;
	/** Why the quit asks first; null when it asks nothing. */
	confirm: "running work" | "background work" | null;
}

const rules = sharedInstance("poolRules");

/**
 * What quitting now would stop, and whether it asks. `resumes` is Settings › General › Continue interrupted work.
 * `background` (an update restart a person started: whether background subagents or jobs run) is left out for a plain
 * quit.
 */
export function quitCheck(facts: readonly WindowTabFact[], resumes: boolean, background?: boolean): QuitCheck {
	return hub().callOnce<QuitCheck>(rules, "quitCheck", { facts, resumes, background });
}
