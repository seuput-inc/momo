/**
 * A turn the core held to a host-issued permission scope (a bot's background Look around): this omp's tool boundary.
 * The core starts it through main (`agent_turn_scope`, src/main/local/agent-control.ts; never a window's, a page's or
 * a paired device's command): `turn_scope.start` takes the scope and starts the wake-up's own turn in one step
 * (`agent-control.ts`, stock `promptCustomMessage` with no streaming behavior: a chat whose main agent works, or whose
 * prompt is being set up, refuses it instead of steering it into that turn). `turn_scope.clear` with the same token
 * asks how that turn stands and releases what is left of it. The `tool_call` guard refuses, on every bind (the main
 * agent, a subagent's rebind, a task worker), what `turn-scope-policy.json` refuses. The core reads the same policy
 * (`native/momo/crates/core/src/agent/permission_scope.rs`) and both check `permission_scope_cases.json`.
 *
 * The scope follows the one turn it admitted: it never lifts while that turn runs, and it lifts at that turn's terminal
 * `agent_end` (stock's `willContinue: true`, an automatic retry's or a compaction's continuation, is not one). An
 * admitted wake-up whose turn never started lets go when stock's prompt settles. The tokens whose turn ended are kept a
 * while, so the core finishes its run on that turn's end alone, never on another turn's idle.
 * Dependency-free: loaded before the area modules, its state on `globalThis` (an isolated subagent's module graph
 * is evaluated afresh).
 */
import POLICY from "./turn-scope-policy.json" with { type: "json" };

export const TURN_SCOPE_START = "turn_scope.start";
export const TURN_SCOPE_CLEAR = "turn_scope.clear";
export const READ_ONLY_LOOK_AROUND = "read_only_look_around";
/** How many ended scopes' tokens are kept for the core's late question. */
export const ENDED_KEPT = 16;

interface HeldScope {
	scope: typeof READ_ONLY_LOOK_AROUND;
	bot: string;
	token: string;
	/** `starting`: its wake-up is being handed to stock; `running`: stock admitted the turn that wake-up starts. */
	phase: "starting" | "running";
	/** The admitted turn's main agent started (its `agent_start`). */
	started: boolean;
}

const STATE = Symbol.for("momo.gui-bridge.turn-scope");
const holder = globalThis as Record<symbol, { held?: HeldScope; ended?: string[] } | undefined>;
holder[STATE] ??= {};
const state = holder[STATE];

/** A start refused because the main agent works or a prompt is being set up: the core reports the run as not started. */
export class TurnScopeBusy extends Error {
	readonly code = "busy";
}

/** The scope this omp's turns run under now, if any. */
export function turnScope(): { scope: string; bot: string; phase: HeldScope["phase"] } | undefined {
	const held = state.held;
	return held && { scope: held.scope, bot: held.bot, phase: held.phase };
}

/** Ends `held` (if it still holds): its token is kept as one whose turn ended. */
function end(held: HeldScope): void {
	if (state.held !== held) return;
	state.held = undefined;
	state.ended = [...(state.ended ?? []).filter(token => token !== held.token), held.token].slice(-ENDED_KEPT);
}

function tokenOf(value: unknown): string {
	if (typeof value !== "string" || !/^[0-9a-f]{16,128}$/.test(value)) throw new Error("turn scope needs its token");
	return value;
}

function busyOf(error: unknown): unknown {
	return error instanceof Error && error.name === "AgentBusyError"
		? new TurnScopeBusy("This chat started a turn first, which a read-only look never joins.")
		: error;
}

/**
 * Holds this omp to the scope `params` names (`{scope, bot, token}`) and has `deliver` start the wake-up's own turn,
 * calling `admitted` when stock admits it (`onPromptAdmitted`): resolves then. Refused while the main agent works or a
 * prompt is being set up (`busy`), or another scope holds; released again when `deliver` throws, rejects or settles
 * before an admission (stock's own busy refusal becomes a {@link TurnScopeBusy}).
 */
export function startScopedTurn(
	params: unknown,
	busy: boolean,
	deliver: (admitted: () => void) => Promise<unknown>,
): Promise<{ scope: string }> {
	const { scope, bot, token } = (params ?? {}) as { scope?: unknown; bot?: unknown; token?: unknown };
	if (scope !== READ_ONLY_LOOK_AROUND || POLICY.scope !== READ_ONLY_LOOK_AROUND)
		throw new Error(`unknown turn scope: ${String(scope)}`);
	if (typeof bot !== "string" || !bot) throw new Error("turn scope needs its bot");
	const checked = tokenOf(token);
	if (state.held) throw new TurnScopeBusy("Another Look around holds this chat.");
	if (busy) throw new TurnScopeBusy("This chat is in a turn, which a read-only look never joins.");
	const held: HeldScope = { scope, bot, token: checked, phase: "starting", started: false };
	state.held = held;
	return new Promise((resolve, reject) => {
		let admitted = false;
		const admit = () => {
			if (admitted || state.held !== held) return;
			admitted = true;
			held.phase = "running";
			resolve({ scope });
		};
		const settled = (error?: unknown) => {
			if (admitted) {
				// Stock's prompt is over: an admitted turn that never started holds nothing any more.
				if (!held.started) end(held);
				return;
			}
			if (state.held === held) state.held = undefined;
			reject(error ?? new Error("The wake-up was dropped before its turn started."));
		};
		let delivering: Promise<unknown>;
		try {
			delivering = deliver(admit);
		} catch (error) {
			settled(busyOf(error));
			return;
		}
		delivering.then(
			() => settled(),
			error => settled(busyOf(error)),
		);
	});
}

/**
 * The core's question and release for the scope its `token` names: `{released: true}` once nothing holds this omp for
 * it, with `ended` when its turn ran here and ended; `{released: false}` while that turn runs or goes on (the scope
 * lifts at its terminal end, never at a clear). Another run's token answers for that run alone.
 */
export function clearScopedTurn(params: unknown): { released: boolean; ended: boolean } {
	const token = tokenOf((params as { token?: unknown } | undefined)?.token);
	if (state.held?.token === token) return { released: false, ended: false };
	return { released: true, ended: state.ended?.includes(token) === true };
}

/**
 * The main agent's turn hooks (`agent_start`, `agent_end`); a subagent's leave it alone. `terminal`: no automatic
 * continuation follows (stock's `willContinue` is not true).
 */
export function noteMainTurn(event: "agent_start" | "agent_end", terminal = true): void {
	const held = state.held;
	if (held?.phase !== "running") return;
	if (event === "agent_start") held.started = true;
	else if (terminal && held.started) end(held);
}

function refusal(what: string): string {
	return POLICY.refusal.replace("{what}", what);
}

function oneLine(text: string): string {
	const line = text.split(/\s+/).filter(Boolean).join(" ");
	return [...line].length > 80 ? `${[...line].slice(0, 80).join("")}…` : line;
}

/** A command line's words, or undefined when it holds a character a shell or `cmd.exe` interprets, or an unclosed quote. */
function plainWords(command: string): string[] | undefined {
	if ([...command].some(c => POLICY.shellMetacharacters.includes(c))) return undefined;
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
				if (chars[i] === c) break;
				word += chars[i];
			}
		} else {
			inWord = true;
			word += c;
		}
	}
	if (inWord) words.push(word);
	return words;
}

interface ShellCommand {
	prefix: string[];
	requires: string[];
	/** The only options it may take before `--`, by whole name (`=`: a value inline); null: `shellArgsRefused`. */
	flags: string[] | null;
}
const SHELL_COMMANDS = POLICY.shellCommands as ShellCommand[];

/**
 * Whether `command` is one of the policy's read-only commands: plain words and a listed start (git's safe global
 * options all before its subcommand); then, for a command with its own options, only those options before any `--`
 * with every required one among them (git takes an unambiguous abbreviation, so only whole names pass), else none of
 * the refused arguments.
 */
export function readOnlyCommand(command: string): boolean {
	const words = plainWords(command);
	if (!words) return false;
	const listed = SHELL_COMMANDS.find(
		({ prefix }) => words.length >= prefix.length && prefix.every((want, i) => words[i] === want),
	);
	if (!listed) return false;
	const rest = words.slice(listed.prefix.length);
	const { flags } = listed;
	if (!flags)
		return (
			listed.requires.every(required => rest.includes(required)) &&
			!rest.some(word => POLICY.shellArgsRefused.some(refused => word === refused || word.startsWith(`${refused}=`)))
		);
	const end = rest.indexOf("--");
	const options = end < 0 ? rest : rest.slice(0, end);
	return (
		listed.requires.every(required => options.includes(required)) &&
		options
			.filter(word => word.startsWith("-"))
			.every(word =>
				flags.some(
					flag => word === flag || (flag.endsWith("=") && word.length > flag.length && word.startsWith(flag)),
				),
			)
	);
}

const CONTROL_TOOLS = POLICY.controlTools as Record<string, string[] | null>;
const ACTION_TOOLS = POLICY.actionTools as Record<string, { actions: string[]; refusedArgs: string[] }>;

/** Why the read-only Look around scope refuses the tool call `tool` with `input`; undefined when it may run. */
export function toolRefusal(tool: string, input: unknown): string | undefined {
	if (POLICY.readTools.includes(tool)) return undefined;
	const fields = (input ?? {}) as Record<string, unknown>;
	const action = typeof fields.action === "string" ? fields.action : undefined;
	const named = action === undefined ? tool : `${tool} ${action}`;
	if (Object.hasOwn(ACTION_TOOLS, tool)) {
		const gated = ACTION_TOOLS[tool];
		const reads = action !== undefined && gated.actions.includes(action);
		const writes = gated.refusedArgs.some(
			arg => fields[arg] !== undefined && fields[arg] !== null && fields[arg] !== false,
		);
		return reads && !writes ? undefined : refusal(named);
	}
	if (POLICY.shellTools.includes(tool)) {
		const command = typeof fields.command === "string" ? fields.command : "";
		return readOnlyCommand(command)
			? undefined
			: `${refusal(`the command \`${oneLine(command)}\``)} ${POLICY.shellHint}`;
	}
	const allowed = Object.hasOwn(CONTROL_TOOLS, tool)
		? CONTROL_TOOLS[tool] === null || (action !== undefined && CONTROL_TOOLS[tool]?.includes(action) === true)
		: false;
	return allowed ? undefined : refusal(named);
}

/** The slice of omp's ExtensionAPI the guard needs; `ctx.agent` names whose event it is. */
type AgentContext = { agent?: { kind?: string } } | undefined;
/** Stock's `AgentEndEvent`: `willContinue` true when an automatic continuation (a retry, a compaction's) follows. */
type AgentEnd = { willContinue?: boolean; isTerminal?: boolean } | undefined;
interface ToolCallHost {
	on(
		event: "tool_call",
		handler: (event: { toolName: string; input?: unknown }) => { block: true; reason: string } | undefined,
	): void;
	on(event: "agent_start", handler: (event: unknown, ctx: AgentContext) => undefined): void;
	on(event: "agent_end", handler: (event: AgentEnd, ctx: AgentContext) => void): void;
}

const guarded = new WeakSet<object>();

/** Whether stock's `agent_end` ends the run: no continuation is scheduled. */
export function terminalEnd(event: AgentEnd): boolean {
	return event?.willContinue !== true && event?.isTerminal !== false;
}

/**
 * Adds the guard once per extension instance (index.ts, on every bind) with the main agent's turn hooks that end the
 * scope. Synchronous: nothing runs before it refuses.
 */
export function installTurnScopeGuard(pi: ToolCallHost): void {
	if (guarded.has(pi)) return;
	guarded.add(pi);
	pi.on("tool_call", event => {
		if (!state.held) return undefined;
		const reason = toolRefusal(event.toolName, event.input);
		return reason ? { block: true, reason } : undefined;
	});
	const main = (ctx: AgentContext) => ctx?.agent?.kind === "main";
	pi.on("agent_start", (_event, ctx) => {
		if (main(ctx)) noteMainTurn("agent_start");
		return undefined;
	});
	pi.on("agent_end", (event, ctx) => {
		if (main(ctx)) noteMainTurn("agent_end", terminalEnd(event));
	});
}
