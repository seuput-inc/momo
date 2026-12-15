/**
 * Momo's control tools as stock presents them. The core registers `momo_item`, `momo_session_open`, … as RPC host
 * tools with no `loadMode` (`set_host_tools`, native `sidecar/lane.rs`), so stock's `tools.commands` (on by default)
 * mounts them as commands of its `bash`, and a chat calls them as `bash` lines (`momo_item --action list`), never as
 * function tools. Stock runs each command of such a line through the dispatched tool's own wrapper, so every
 * `tool_call` guard sees it again as its own call, under that tool's name and with its parsed arguments.
 *
 * Only the dynamic import below loads stock: agent-control.ts reaches this module through turn-scope.ts, and the GUI's
 * vitest loads that without omp.
 */

/** The slice of stock's AgentSession these checks read. */
export interface ToolCommandSession {
	getToolByName?(name: string): { servesToolCommandLine?(command: string): boolean } | undefined;
	hasRpcHostTool?(name: string): boolean;
}

/**
 * The tool each command of a `bash` call runs, in order, when the line only dispatches tool commands. Stock's own
 * classifier decides that (`BashTool.servesToolCommandLine`, by which stock approves such a line as a read): every
 * simple command is a mounted tool command, joined only by `;`, `&&`, `||`, `|` and newlines, with no redirection,
 * expansion, substitution, grouping, comment, backgrounding or assignment prefix, so the line runs no program. Stock's
 * tokenizer, which splits the line where that classifier does, names each command's tool. Undefined for any other
 * line, and for a session whose `bash` has no such classifier.
 */
export async function toolCommandLine(
	input: unknown,
	session: ToolCommandSession | undefined,
): Promise<string[] | undefined> {
	const command = (input as { command?: unknown } | undefined)?.command;
	if (typeof command !== "string") return undefined;
	try {
		if (session?.getToolByName?.("bash")?.servesToolCommandLine?.(command) !== true) return undefined;
		const { tokenizeShellSegments } = await import("./omp/pi-coding-agent/tools/shell-tokenize");
		const names = tokenizeShellSegments(command).map(([name]) => name);
		return names.length > 0 && names.every(name => typeof name === "string") ? names : undefined;
	} catch {
		return undefined;
	}
}

/** One of Momo's control tools: a `momo_*` tool the core registered in this session (not an extension's namesake). */
export function momoControlTool(name: string, session: ToolCommandSession | undefined): boolean {
	try {
		return /^momo_[a-z][a-z0-9_]*$/.test(name) && session?.hasRpcHostTool?.(name) === true;
	} catch {
		// If the session can't attest the host registration, never admit a namesake as a tool command.
		return false;
	}
}
