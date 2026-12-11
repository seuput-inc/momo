import type { SshTarget } from "./ssh-tools";

export interface TerminalSnapshot {
	id: string;
	output: string;
	/** Where `output` ends in the session's stream: the next `list` names it. With a `budget` this can be short of the end. */
	offset: number;
	exited: boolean;
	exitCode?: number;
	error?: string;
	/** Which run of its shell this is (a restart makes a new one; it stays after the shell exits). */
	incarnation?: string;
	/** The PTY's current size; absent from a host that predates the viewer lease. */
	cols?: number;
	rows?: number;
	/** Who may size this PTY for the asking viewer: it did (`you`), another viewer did (`other`), or nobody. */
	lease?: TerminalLeaseState;
	/**
	 * The offset this viewer asked from is older than the kept scrollback (it fell behind by more than the scrollback,
	 * it starts on a stream whose head was cut, or another viewer cleared it): `output` starts at the oldest kept
	 * character, so the viewer clears its screen before writing it instead of continuing a stream with a hole in it.
	 */
	gap?: boolean;
	/** The name a person gave this terminal (Rename); absent: none, the program's title or the shell's name show. */
	title?: string;
	/** The shell's program name (`zsh`, `pwsh`), what its tab reads until a program or a person names it. */
	shell?: string;
	/**
	 * The answer to `busy`: a command runs in the shell's foreground (true) or none does (false); absent where the
	 * worker could not tell, which a close treats as running.
	 */
	busy?: boolean;
}
/**
 * What a restart keeps of one side-panel terminal (`crates/base/src/termhistory.rs`): its tab's session file, its
 * order among the tab's terminals, the folder its shell was in, the shell, how it ended, and the tail of its output.
 */
export interface TerminalCheckpoint {
	session: string;
	id: string;
	order: number;
	cwd: string;
	shell?: string;
	exited: boolean;
	exitCode?: number;
	error?: string;
	history: string;
}
/** A viewer's standing on a PTY's size. */
export type TerminalLeaseState = "you" | "other" | "free";
/** The selected terminal number as the tool prints it, and the number of trailing lines to read. */
export interface TerminalRead {
	pick: string;
	lines: number;
}
/** A shell the Terminal panel can start (main/terminal/shells.ts); `path` names it. */
export interface TerminalShell {
	path: string;
	name: string;
	args: string[];
}
/** Pref holding the shell path new terminals start with; unset or unknown = the first detected shell. */
export const TERMINAL_SHELL_PREF = "terminalShell";
/** The quick terminal's stand-in tab id: a window's own terminals in the home folder, kept by no session. */
export const SCRATCH_TERMINAL_TAB = "~scratch";
/**
 * The key a tab's terminals are kept under (the core's `ipc/terminal.rs`; its resource read matches it): the owner window's
 * webContents id and the tab id, `SCRATCH_TERMINAL_TAB` for that window's quick terminal. A paired device's terminals
 * are keyed `peer:<deviceId>:<tabId>` instead.
 */
export function terminalOwnerKey(windowId: number, tabId: string): string {
	return `${windowId}:${tabId}`;
}
/** The window and tab a local terminal owner key names; null for a paired device's key or any other string. */
export function parseTerminalOwner(owner: string): { windowId: number; tabId: string } | null {
	const match = /^(\d+):(.+)$/.exec(owner);
	return match ? { windowId: Number(match[1]), tabId: match[2] } : null;
}
/** A web viewer's `list` is held at most this long when nothing new has been written. */
export const TERMINAL_POLL_MAX_WAIT_MS = 1000;
/** The most output (UTF-16 units) one reply carries to a web viewer: the viewer acknowledges it by asking again. */
export const TERMINAL_OUTPUT_BUDGET = 64 * 1024;
export type TerminalOperation =
	/**
	 * `waitMs`: hold the answer until some listed session has output past its offset, any session changed (exit, size,
	 * restart, close, clear, claim), or this long (a viewport's long poll; at most `TERMINAL_POLL_MAX_WAIT_MS`). `budget`: cut each session's `output` to this many units.
	 */
	| { action: "list"; offsets?: Record<string, number>; waitMs?: number; budget?: number }
	/**
	 * `shell`: a detected shell's path; omitted = this computer's default. `ssh`: a saved host of Settings › SSH, which
	 * main turns into its `ssh` run (`program`, never accepted from a page). `title`: the terminal's name from the start.
	 */
	| {
			action: "create";
			cols: number;
			rows: number;
			shell?: string;
			ssh?: SshTarget;
			title?: string;
			program?: { path: string; args: string[] };
			/**
			 * A split: the terminal it was split from (T01). The worker that owns that PTY starts the new shell in the
			 * folder that shell is in now; an ended shell, another owner's terminal, a folder that is gone or an OS that
			 * cannot say leave the tab's folder.
			 */
			from?: string;
	  }
	| { action: "write"; id: string; data: string }
	| { action: "resize"; id: string; cols: number; rows: number }
	/** Take the PTY's size from whoever has it (the viewer's next `resize` is then applied). */
	| { action: "claim"; id: string }
	/**
	 * Make the program in the PTY draw its screen again (it is resized one row shorter and back): a viewer asks once its
	 * screen stayed blank after a `gap` replay settled. Answered as a list without output.
	 */
	| { action: "redraw"; id: string }
	/** Name the terminal for every viewer; "" gives it back its program's or shell's name. */
	| { action: "rename"; id: string; title: string }
	/** Whether a command runs in the shell (`busy` on its row): a close asks first only then (Orca FT22). */
	| { action: "close" | "restart" | "clear" | "busy"; id: string };
export interface TerminalApi {
	request(tabId: string, operation: TerminalOperation): Promise<TerminalSnapshot[]>;
	/** Shells the tab's computer can start (a paired host's for its tabs), the default first. */
	shells(tabId?: string): Promise<TerminalShell[]>;
}
