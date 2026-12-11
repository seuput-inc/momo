/**
 * Side-panel terminals across a restart (D92, after Orca's PTY checkpoints). A PTY does not outlive the terminals
 * worker (its stdin closing ends every shell), so what survives is each terminal's output tail and folder. The core
 * owns this computer's terminals (`crates/services/src/terminal`, B3-41): it brings a session's saved terminals back
 * before a tab's first request, asks the worker for checkpoints while they live, and the worker's reader writes and
 * removes each history file (`crates/services/src/stock/scrollback.rs`, `termhistory.rs`). Main only hands the core
 * its settings (again on every core it starts) and, at a quit, asks for the last pass: from then on nothing is
 * disposed, here (a paired device's terminals, `requests.ts`) or in the core.
 */
import { uiLanguageFromLocale } from "../../shared/ui-language";
import { core } from "../core/process";
import { MAIN_TEXT } from "../i18n-text";

/** The quit's last pass, bounded so a stuck worker never holds the exit. */
export const QUIT_SAVE_MS = 3_000;

export interface TerminalHistoryConfig {
	userData: string;
	/** The system locale, for the restored line's language when the preference names none. */
	locale: string;
}

let config: TerminalHistoryConfig | null = null;
let quitting = false;
let followsCore = false;

function send(): void {
	void core()
		.call("terminal.history", {
			userData: config?.userData ?? null,
			notices: MAIN_TEXT["terminal.restored"],
			language: uiLanguageFromLocale(config?.locale),
		})
		.catch(() => {});
}

/** Turns history on (null: off, as before `index.ts` configures it, and between tests). */
export function configureTerminalHistory(next: TerminalHistoryConfig | null): void {
	config = next;
	quitting = false;
	if (!followsCore && next) {
		followsCore = true;
		core().on?.("ready", send);
	}
	send();
}

/** A quit is saving the terminals: they end with the worker and their history stays for the next launch. */
export function terminalsQuitting(): boolean {
	return quitting;
}

/** The quit's last pass over every terminal, written before the core is stopped. */
export async function saveTerminalsForQuit(): Promise<void> {
	if (quitting) return;
	quitting = true;
	if (!config) return;
	await core()
		.call("terminal.saveForQuit", {}, { timeoutMs: QUIT_SAVE_MS + 1_000 })
		.then(() => undefined)
		.catch(() => {});
}
