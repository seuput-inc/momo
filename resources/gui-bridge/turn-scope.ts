/**
 * A turn the core held to a host-issued permission scope (a bot's background memory upkeep): this omp's tool boundary.
 * The core starts it through main (`agent_turn_scope`, src/main/local/agent-control.ts; never a window's, a page's or
 * a paired device's command): `turn_scope.start` takes the scope and starts the wake-up's own turn in one step
 * (`agent-control.ts`, stock `promptCustomMessage` with no streaming behavior: a chat whose main agent works, or whose
 * prompt is being set up, refuses it instead of steering it into that turn). `turn_scope.clear` with the same token
 * asks how that turn stands and releases what is left of it; `turn_scope.stop` with it stops that turn alone. The `tool_call` guard refuses, on every bind (the main
 * agent, a subagent's rebind, a task worker), what `turn-scope-policy.json` refuses. The core reads the same policy
 * (`native/momo/crates/agent/src/agent/permission_scope.rs`) and both check `permission_scope_cases.json`.
 *
 * The scope follows the one turn it admitted: it never lifts while that turn runs, and it lifts at that turn's terminal
 * `agent_end` (stock's `willContinue: true`, an automatic retry's or a compaction's continuation, is not one). An
 * admitted wake-up whose turn never started lets go when stock's prompt settles, as a failed turn. How each token's turn
 * ended is kept a while, so the core finishes its run on that turn's own end alone, never on another turn's idle.
 * Dependency-free: loaded before the area modules, its state on `globalThis` (an isolated subagent's module graph
 * is evaluated afresh).
 */
import { posix } from "node:path";
import DELETE from "./shell-delete-policy.json" with { type: "json" };
import { momoControlTool, type ToolCommandSession, toolCommandLine } from "./tool-command-line";
import POLICY from "./turn-scope-policy.json" with { type: "json" };

export const TURN_SCOPE_START = "turn_scope.start";
export const TURN_SCOPE_CLEAR = "turn_scope.clear";
export const TURN_SCOPE_STOP = "turn_scope.stop";
export const MEMORY_UPKEEP = "memory_upkeep";
/** How many ended scopes' outcomes are kept for the core's late question. */
export const ENDED_KEPT = 16;

interface HeldScope {
	scope: typeof MEMORY_UPKEEP;
	bot: string;
	token: string;
	/** `starting`: its wake-up is being handed to stock; `running`: stock admitted the turn that wake-up starts. */
	phase: "starting" | "running";
	/** The admitted turn's main agent started (its `agent_start`). */
	started: boolean;
	/** The core stopped this run (`turn_scope.stop`): its turn is aborted as soon as there is one. */
	stopRequested?: boolean;
	/** Aborts the chat's current turn (stock `AgentSession.abort`), given by the stop. */
	abort?: () => void;
}

/**
 * How a scope's turn ended: `ended` at its terminal `agent_end` (with the last assistant message's stop reason and
 * error), `failed` when stock's prompt settled before the turn started, `stopped` when the core's stop ended it.
 */
export interface TurnEnd {
	status: "ended" | "failed" | "stopped";
	stopReason?: string;
	error?: string;
}

const STATE = Symbol.for("momo.gui-bridge.turn-scope");
const holder = globalThis as Record<symbol, { held?: HeldScope; ends?: (TurnEnd & { token: string })[] } | undefined>;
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

/** Ends `held` (if it still holds): how its turn ended is kept under its token; a stopped turn reads as stopped. */
function end(held: HeldScope, outcome: TurnEnd): void {
	if (state.held !== held) return;
	state.held = undefined;
	const kept = held.stopRequested ? { status: "stopped" as const } : outcome;
	state.ends = [
		...(state.ends ?? []).filter(({ token }) => token !== held.token),
		{ ...kept, token: held.token },
	].slice(-ENDED_KEPT);
}

function messageOf(error: unknown): string {
	return error instanceof Error ? error.message : String(error);
}

function tokenOf(value: unknown): string {
	if (typeof value !== "string" || !/^[0-9a-f]{16,128}$/.test(value)) throw new Error("turn scope needs its token");
	return value;
}

function busyOf(error: unknown): unknown {
	return error instanceof Error && error.name === "AgentBusyError"
		? new TurnScopeBusy("This chat started a turn first, which memory upkeep never joins.")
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
	if (scope !== MEMORY_UPKEEP || POLICY.scope !== MEMORY_UPKEEP)
		throw new Error(`unknown turn scope: ${String(scope)}`);
	if (typeof bot !== "string" || !bot) throw new Error("turn scope needs its bot");
	const checked = tokenOf(token);
	if (state.held) throw new TurnScopeBusy("Another upkeep run holds this chat.");
	if (busy) throw new TurnScopeBusy("This chat is in a turn, which memory upkeep never joins.");
	const held: HeldScope = { scope, bot, token: checked, phase: "starting", started: false };
	state.held = held;
	return new Promise((resolve, reject) => {
		let admitted = false;
		const admit = () => {
			if (admitted || state.held !== held) return;
			admitted = true;
			held.phase = "running";
			// Stopped while stock admitted it: the admitted prompt is aborted (outside stock's own admission call).
			if (held.stopRequested) queueMicrotask(() => held.abort?.());
			resolve({ scope });
		};
		const settled = (error?: unknown) => {
			if (admitted) {
				// Stock's prompt is over: an admitted turn that never started failed (its prompt's setup or delivery).
				if (!held.started)
					end(held, {
						status: "failed",
						error: error === undefined ? "The upkeep turn ended before it started." : messageOf(error),
					});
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
 * it, with `end` (how its turn ended) when it was admitted here; `{released: false}` while that turn runs or goes on (the
 * scope lifts at its terminal end, never at a clear). Another run's token answers for that run alone.
 */
export function clearScopedTurn(params: unknown): { released: boolean; end?: TurnEnd } {
	const token = tokenOf((params as { token?: unknown } | undefined)?.token);
	if (state.held?.token === token) return { released: false };
	const kept = state.ends?.find(ended => ended.token === token);
	if (!kept) return { released: true };
	const { token: _token, ...end } = kept;
	return { released: true, end };
}

/**
 * The core's stop for the run its `token` names: aborts that run's turn alone (`abort`, stock's), and only while this
 * omp holds that token's scope; admitted but not started yet, the turn is aborted as it is admitted or starts. Any other
 * turn (a person's, after the memory upkeep ended) is never touched: `{stopped: false}`.
 */
export function stopScopedTurn(params: unknown, abort: () => void): { stopped: boolean } {
	const token = tokenOf((params as { token?: unknown } | undefined)?.token);
	const held = state.held;
	if (held?.token !== token) return { stopped: false };
	held.stopRequested = true;
	held.abort = abort;
	if (held.phase === "running") abort();
	return { stopped: true };
}

/** The last assistant message's stop reason and error in stock's `agent_end` messages. */
function lastAssistant(messages: readonly unknown[] | undefined): { stopReason?: string; error?: string } {
	const last = [...(messages ?? [])]
		.reverse()
		.find(message => (message as { role?: unknown } | null)?.role === "assistant") as
		| { stopReason?: unknown; errorMessage?: unknown }
		| undefined;
	return {
		...(typeof last?.stopReason === "string" ? { stopReason: last.stopReason } : {}),
		...(typeof last?.errorMessage === "string" ? { error: last.errorMessage } : {}),
	};
}

/**
 * The main agent's turn hooks (`agent_start`, `agent_end`); a subagent's leave it alone. `terminal`: no automatic
 * continuation follows (stock's `willContinue` is not true). `abort`: the hook's own (`ctx.abort`), for a stopped run's
 * turn that starts after all.
 */
export function noteMainTurn(
	event: "agent_start" | "agent_end",
	terminal = true,
	messages?: readonly unknown[],
	abort?: () => void,
): void {
	const held = state.held;
	if (held?.phase !== "running") return;
	if (event === "agent_start") {
		held.started = true;
		if (held.stopRequested) (abort ?? held.abort)?.();
	} else if (terminal && held.started) end(held, { status: "ended", ...lastAssistant(messages) });
}

function refusal(what: string): string {
	return POLICY.refusal.replace("{what}", what);
}

function oneLine(text: string): string {
	const line = text.split(/\s+/).filter(Boolean).join(" ");
	return [...line].length > 80 ? `${[...line].slice(0, 80).join("")}…` : line;
}

/** A command line's words, or undefined when it holds a character a shell or `cmd.exe` interprets, or an unclosed quote. */
export function plainWords(command: string): string[] | undefined {
	// Ignore literal DOS short-name tildes only while checking shell syntax. Keep the original words.
	const syntax = command.replace(/([a-z0-9])~(?=\d)/gi, "$1");
	if ([...syntax].some(c => POLICY.shellMetacharacters.includes(c))) return undefined;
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
	/** The only options it may take before `--`, by whole name; one ending in `=` takes a value, inline after it. */
	flags: string[];
	/** Such a value may also be the next word (`gh`'s flags), never one that starts with `-`. */
	spaced?: boolean;
}
const SHELL_COMMANDS = POLICY.shellCommands as ShellCommand[];

/**
 * Whether `command` is one of the policy's read-only commands: plain words and a listed start (git's safe global
 * options all before its subcommand); then only its own options before any `--`, each by its whole name (git takes an
 * unambiguous abbreviation, so only whole names pass), with every required one among them.
 */
export function readOnlyCommand(command: string): boolean {
	return matchesShellCommand(plainWords(command), SHELL_COMMANDS);
}

export function matchesShellCommand(words: string[] | undefined, commands: readonly ShellCommand[]): boolean {
	if (!words) return false;
	const listed = commands.find(
		({ prefix }) => words.length >= prefix.length && prefix.every((want, i) => words[i] === want),
	);
	if (!listed) return false;
	const rest = words.slice(listed.prefix.length);
	const end = rest.indexOf("--");
	const options = end < 0 ? rest : rest.slice(0, end);
	if (!listed.requires.every(required => options.includes(required))) return false;
	for (let i = 0; i < options.length; i++) {
		const word = options[i];
		if (!word.startsWith("-")) continue;
		if (listed.flags.includes(word)) continue;
		if (listed.flags.some(flag => flag.endsWith("=") && word.length > flag.length && word.startsWith(flag))) continue;
		const value = options[i + 1];
		if (listed.spaced && listed.flags.includes(`${word}=`) && value !== undefined && !value.startsWith("-")) {
			i++;
			continue;
		}
		return false;
	}
	return true;
}

const CONTROL_TOOLS = POLICY.controlTools as Record<string, string[] | null>;
const ACTION_TOOLS = POLICY.actionTools as Record<string, { actions: string[]; refusedArgs: string[] }>;

/** Why the read-only memory upkeep scope refuses the tool call `tool` with `input`; undefined when it may run. */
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
type AgentContext = { agent?: { kind?: string }; abort?(): void } | undefined;
/**
 * Stock's `AgentEndEvent`: `willContinue` true when an automatic continuation (a retry, a compaction's) follows;
 * `messages` the turn's, its last assistant message with the turn's stop reason and error.
 */
type AgentEnd = { willContinue?: boolean; isTerminal?: boolean; messages?: readonly unknown[] } | undefined;
type Refusal = { block: true; reason: string } | undefined;
interface ToolCallHost {
	on(event: "tool_call", handler: (event: { toolName: string; input?: unknown }) => Refusal | Promise<Refusal>): void;
	on(event: "agent_start", handler: (event: unknown, ctx: AgentContext) => undefined): void;
	on(event: "agent_end", handler: (event: AgentEnd, ctx: AgentContext) => void): void;
	/** omp's package index, which reaches the main agent's session. */
	pi?: { MAIN_AGENT_ID: string; AgentRegistry: { global(): { get(id: string): { session: unknown } | undefined } } };
}

function mainSession(pi: ToolCallHost): ToolCommandSession | undefined {
	try {
		return pi.pi?.AgentRegistry.global().get(pi.pi.MAIN_AGENT_ID)?.session as ToolCommandSession | undefined;
	} catch {
		return undefined;
	}
}

const guarded = new WeakSet<object>();
const deleteCommand = new RegExp(DELETE.command.join(""), "gi");
const operand = new RegExp(DELETE.operand, "gi");
const protectedRoot = new RegExp(DELETE.root.join(""), "i");

function deletesRoot(command: string): boolean {
	for (const [, args] of command.matchAll(deleteCommand)) {
		for (const [, double, single, bare] of args.matchAll(operand)) {
			const path = (double ?? single ?? bare).replaceAll("\\ ", " ").replaceAll("\\", "/");
			if (protectedRoot.test(posix.normalize(path))) return true;
		}
	}
	return false;
}

/** Whether stock's `agent_end` ends the run: no continuation is scheduled. */
export function terminalEnd(event: AgentEnd): boolean {
	return event?.willContinue !== true && event?.isTerminal !== false;
}

/**
 * Adds the guard once per extension instance (index.ts, on every bind) with the main agent's turn hooks that end the
 * scope. Synchronous, but for a `bash` line of stock tool commands, which waits for stock's tokenizer: the call waits
 * for the answer either way.
 */
export function installTurnScopeGuard(pi: ToolCallHost): void {
	if (guarded.has(pi)) return;
	guarded.add(pi);
	pi.on("tool_call", event => {
		if (POLICY.shellTools.includes(event.toolName)) {
			const command = (event.input as { command?: unknown } | undefined)?.command;
			if (typeof command === "string" && deletesRoot(command)) return { block: true, reason: DELETE.refusal };
		}
		if (!state.held) return undefined;
		const reason = toolRefusal(event.toolName, event.input);
		if (!reason) return undefined;
		const refusal = { block: true as const, reason };
		const session = event.toolName === "bash" ? mainSession(pi) : undefined;
		if (!session) return refusal;
		// The scope's Momo tools as stock mounts them (tool-command-line.ts): each command comes back here as its own
		// call, whose action `toolRefusal` checks.
		return toolCommandLine(event.input, session).then(names =>
			names?.every(name => Object.hasOwn(CONTROL_TOOLS, name) && momoControlTool(name, session))
				? undefined
				: refusal,
		);
	});
	const main = (ctx: AgentContext) => ctx?.agent?.kind === "main";
	pi.on("agent_start", (_event, ctx) => {
		if (main(ctx)) noteMainTurn("agent_start", true, undefined, ctx?.abort && (() => ctx.abort?.()));
		return undefined;
	});
	pi.on("agent_end", (event, ctx) => {
		if (main(ctx)) noteMainTurn("agent_end", terminalEnd(event), event?.messages);
	});
}
