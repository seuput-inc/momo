/**
 * A turn the core held to a host-issued permission scope (a bot's background Look around): this omp's tool boundary.
 * Main sends `turn_scope.set` (`agent_turn_scope`, src/main/local/agent-control.ts) before the Look around's mail
 * and `turn_scope.set` with `scope: null` when its run ends; the `tool_call` guard refuses, on every bind (the main
 * agent, a subagent's rebind, a task worker), what `turn-scope-policy.json` refuses. The core reads the same policy
 * (`native/momo/crates/core/src/agent/permission_scope.rs`) and both check `permission_scope_cases.json`.
 *
 * The scope holds from the set to the clear, or until the main connection that set it closes (a core that restarted
 * forgot it), so a prompt that slipped in between is held too and the chat's next turn after the run is not.
 * Dependency-free: loaded before the area modules, its state on `globalThis` (an isolated subagent's module graph
 * is evaluated afresh).
 */
import POLICY from "./turn-scope-policy.json" with { type: "json" };

export const TURN_SCOPE_METHOD = "turn_scope.set";
export const READ_ONLY_LOOK_AROUND = "read_only_look_around";

interface HeldScope {
	scope: typeof READ_ONLY_LOOK_AROUND;
	bot?: string;
	owner: object;
}

const STATE = Symbol.for("momo.gui-bridge.turn-scope");
const holder = globalThis as Record<symbol, { held?: HeldScope } | undefined>;
holder[STATE] ??= {};
const state = holder[STATE];

/** The scope this omp's turns run under now, if any. */
export function turnScope(): { scope: string; bot?: string } | undefined {
	const held = state.held;
	return held && { scope: held.scope, ...(held.bot === undefined ? {} : { bot: held.bot }) };
}

/** `turn_scope.set` from the connection `owner`: holds or clears the scope. Throws on anything but a known scope. */
export function setTurnScope(owner: object, params: unknown): { scope: string | null } {
	const { scope, bot } = (params ?? {}) as { scope?: unknown; bot?: unknown };
	if (scope === null || scope === undefined) {
		state.held = undefined;
		return { scope: null };
	}
	if (scope !== READ_ONLY_LOOK_AROUND || POLICY.scope !== READ_ONLY_LOOK_AROUND)
		throw new Error(`unknown turn scope: ${String(scope)}`);
	state.held = { scope, owner, ...(typeof bot === "string" && bot !== "" ? { bot } : {}) };
	return { scope };
}

/** The connection `owner` closed: a scope it set goes with it. */
export function releaseTurnScope(owner: object): void {
	if (state.held?.owner === owner) state.held = undefined;
}

function refusal(what: string): string {
	return POLICY.refusal.replace("{what}", what);
}

function oneLine(text: string): string {
	const line = text.split(/\s+/).filter(Boolean).join(" ");
	return [...line].length > 80 ? `${[...line].slice(0, 80).join("")}…` : line;
}

const OPERATORS = new Set([
	";",
	"&",
	"|",
	"<",
	">",
	"(",
	")",
	"$",
	"`",
	"\\",
	"\n",
	"\r",
	"{",
	"}",
	"*",
	"?",
	"~",
	"#",
	"!",
]);

/** A POSIX command line's plain words, or undefined when it holds an operator, redirection, substitution or escape. */
function plainWords(command: string): string[] | undefined {
	const words: string[] = [];
	let word = "";
	let inWord = false;
	const chars = [...command];
	for (let i = 0; i < chars.length; i++) {
		const c = chars[i];
		if (c === " " || c === "\t") {
			if (inWord) words.push(word);
			word = "";
			inWord = false;
		} else if (c === "'" || c === '"') {
			inWord = true;
			for (i++; ; i++) {
				if (i >= chars.length) return undefined;
				const inner = chars[i];
				if (inner === c) break;
				if (c === '"' && (inner === "$" || inner === "`" || inner === "\\")) return undefined;
				word += inner;
			}
		} else if (OPERATORS.has(c)) {
			return undefined;
		} else {
			inWord = true;
			word += c;
		}
	}
	if (inWord) words.push(word);
	return words;
}

/** Whether `command` is one of the policy's read-only commands, given as plain words. */
export function readOnlyCommand(command: string): boolean {
	const words = plainWords(command);
	if (!words) return false;
	const listed = POLICY.shellCommands.some(
		prefix => words.length >= prefix.length && prefix.every((want, i) => words[i] === want),
	);
	return (
		listed &&
		!words.some(word => POLICY.shellArgsRefused.some(refused => word === refused || word.startsWith(`${refused}=`)))
	);
}

const CONTROL_TOOLS = POLICY.controlTools as Record<string, string[] | null>;

/** Why the read-only Look around scope refuses the tool call `tool` with `input`; undefined when it may run. */
export function toolRefusal(tool: string, input: unknown): string | undefined {
	if (POLICY.readTools.includes(tool)) return undefined;
	const fields = (input ?? {}) as { command?: unknown; action?: unknown; bot?: unknown };
	if (POLICY.shellTools.includes(tool)) {
		const command = typeof fields.command === "string" ? fields.command : "";
		return readOnlyCommand(command) ? undefined : refusal(`the command \`${oneLine(command)}\``);
	}
	const action = typeof fields.action === "string" ? fields.action : undefined;
	const allowed = Object.hasOwn(CONTROL_TOOLS, tool)
		? CONTROL_TOOLS[tool] === null || (action !== undefined && CONTROL_TOOLS[tool]?.includes(action) === true)
		: false;
	return allowed ? undefined : refusal(action === undefined ? tool : `${tool} ${action}`);
}

/** The slice of omp's ExtensionAPI the guard needs. */
interface ToolCallHost {
	on(
		event: "tool_call",
		handler: (event: { toolName: string; input?: unknown }) => { block: true; reason: string } | undefined,
	): void;
}

const guarded = new WeakSet<object>();

/** Adds the guard once per extension instance (index.ts, on every bind). Synchronous: nothing runs before it refuses. */
export function installTurnScopeGuard(pi: ToolCallHost): void {
	if (guarded.has(pi)) return;
	guarded.add(pi);
	pi.on("tool_call", event => {
		if (!state.held) return undefined;
		const reason = toolRefusal(event.toolName, event.input);
		return reason ? { block: true, reason } : undefined;
	});
}
