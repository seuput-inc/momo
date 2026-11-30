/**
 * The one line a run of tool calls reads as ("Read 2 files, ran 3 commands, and edited 1 file"), adapted from Orca's
 * `native-chat-tool-run-sentence.ts` and the row-word categories of `native-chat-tool-icon.ts`
 * (src/shared/native-chat/tools/, MIT, see THIRD_PARTY_NOTICES.txt): categories in first-use order, so the sentence
 * follows the work, past tense once settled and present while live, only the first clause capitalized.
 *
 * Momo's change: it classifies stock omp's tool names (and Claude's, for imported transcripts) instead of Orca's
 * journal blocks; the caller names each call (a device call by its device, not as the write that carried it) and the
 * words come from the caller, so the page translates them. A settled lone call with a command reads as that command,
 * as Orca's does (`toolInputCommand`, `summarizeToolInput`: whitespace collapsed, 160 characters).
 */

export type ToolRunCategory =
	| "read"
	| "search"
	| "listFiles"
	| "command"
	| "fileChange"
	| "webSearch"
	| "browser"
	| "mcp"
	| "agents"
	| "plan"
	| "other";

const CATEGORY_BY_TOOL = new Map<string, ToolRunCategory>([
	["read", "read"],
	["grep", "search"],
	["glob", "search"],
	["find", "search"],
	["ast_grep", "search"],
	["lsp", "search"],
	["ls", "listFiles"],
	["list", "listFiles"],
	["bash", "command"],
	["eval", "command"],
	["python", "command"],
	["py", "command"],
	["js", "command"],
	["javascript", "command"],
	["exec", "command"],
	["edit", "fileChange"],
	["write", "fileChange"],
	["apply_patch", "fileChange"],
	["ast_edit", "fileChange"],
	["multiedit", "fileChange"],
	["web_search", "webSearch"],
	["websearch", "webSearch"],
	["webfetch", "webSearch"],
	["browser", "browser"],
	["computer", "browser"],
	["task", "agents"],
	["agent", "agents"],
	["subagent", "agents"],
	["todo", "plan"],
	["todo_write", "plan"],
	["todowrite", "plan"],
	["set_todos", "plan"],
	["update_plan", "plan"],
]);

export function toolRunCategory(toolName: string): ToolRunCategory {
	const name = toolName.toLowerCase();
	if (name.startsWith("mcp__")) return "mcp";
	return CATEGORY_BY_TOOL.get(name) ?? "other";
}

export type ToolRunClause = { category: ToolRunCategory; count: number };

/** Count categories in first-use order so the sentence follows the work, not count ranking. */
export function toolRunClauses(toolNames: readonly string[]): ToolRunClause[] {
	const counts = new Map<ToolRunCategory, number>();
	for (const name of toolNames) {
		const category = toolRunCategory(name);
		counts.set(category, (counts.get(category) ?? 0) + 1);
	}
	return [...counts].map(([category, count]) => ({ category, count }));
}

export interface ToolRunSentenceWords {
	clause: (category: ToolRunCategory, count: number, live: boolean) => string;
	pair: (first: string, second: string) => string;
	list: (leading: readonly string[], last: string) => string;
	/** How a clause after the first starts; English lowercases it, Korean keeps it. */
	continuation?: (clause: string) => string;
}

/** Capitalize only the first clause; later clauses go through `continuation`. */
export function joinToolRunClauses(clauses: readonly string[], words: Omit<ToolRunSentenceWords, "clause">): string {
	const continued = clauses.map((clause, index) =>
		index === 0 || clause.length === 0 ? clause : (words.continuation?.(clause) ?? clause),
	);
	if (continued.length === 0) return "";
	if (continued.length === 1) return continued[0] ?? "";
	if (continued.length === 2) return words.pair(continued[0] ?? "", continued[1] ?? "");
	return words.list(continued.slice(0, -1), continued.at(-1) ?? "");
}

/** A call as the sentence reads it: its tool's name and, for a shell call, its command. */
export interface ToolRunCall {
	name: string;
	command?: unknown;
}

const MAX_COMMAND_PREVIEW = 160;

/** A command as one bounded line, or null when there is none worth showing. */
export function commandPreview(command: unknown): string | null {
	const text = Array.isArray(command) && command.every(part => typeof part === "string") ? command.join(" ") : command;
	if (typeof text !== "string") return null;
	const collapsed = text.replace(/\s+/g, " ").trim();
	if (!collapsed) return null;
	return collapsed.length <= MAX_COMMAND_PREVIEW ? collapsed : `${collapsed.slice(0, MAX_COMMAND_PREVIEW - 1)}…`;
}

/** The run's sentence, or null for a run of no tool calls. */
export function toolRunSentence(
	calls: readonly ToolRunCall[],
	{ live = false }: { live?: boolean },
	words: ToolRunSentenceWords,
): string | null {
	// A settled lone shell call shows its command; while live the header keeps its shape as calls arrive.
	const [only] = calls;
	if (calls.length === 1 && only && !live) {
		const command = commandPreview(only.command);
		if (command) return command;
	}
	const clauses = toolRunClauses(calls.map(call => call.name));
	if (clauses.length === 0) return null;
	return joinToolRunClauses(
		clauses.map(({ category, count }) => words.clause(category, count, live)),
		words,
	);
}
