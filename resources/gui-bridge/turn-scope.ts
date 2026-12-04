/**
 * A turn the core held to a host-issued permission scope (a bot's background Look around): this omp's tool boundary.
 * The core starts it through main (`agent_turn_scope`, src/main/local/agent-control.ts; never a window's, a page's or
 * a paired device's command): `turn_scope.start` takes the scope and the wake-up in one step (`agent-control.ts`),
 * refused while the main agent works, so the wake-up never joins someone else's turn; `turn_scope.clear` with the
 * same token releases it. The `tool_call` guard refuses, on every bind (the main agent, a subagent's rebind, a task
 * worker), what `turn-scope-policy.json` refuses. The core reads the same policy
 * (`native/momo/crates/core/src/agent/permission_scope.rs`) and both check `permission_scope_cases.json`.
 *
 * The scope never lifts while a turn runs: the turn it started ends it (the main agent's last `agent_end`), and a clear
 * that comes while any turn runs waits for that end. A user's turn that started first is held too; the scope stays
 * for the wake-up's own turn after it. A wake-up that never started a turn lets go after `STARTING_MS`.
 * Dependency-free: loaded before the area modules, its state on `globalThis` (an isolated subagent's module graph
 * is evaluated afresh).
 */
import POLICY from "./turn-scope-policy.json" with { type: "json" };

export const TURN_SCOPE_START = "turn_scope.start";
export const TURN_SCOPE_CLEAR = "turn_scope.clear";
export const READ_ONLY_LOOK_AROUND = "read_only_look_around";
/** How long a scope whose wake-up started no turn is held (the core's own wait, `wake_turn_start_ms`). */
export const STARTING_MS = 120_000;

interface HeldScope {
	scope: typeof READ_ONLY_LOOK_AROUND;
	bot: string;
	token: string;
	/** `starting`: the wake-up went, its turn has not begun; `running`: its turn runs. */
	phase: "starting" | "running";
	/** A turn that began before the wake-up's (a user's prompt in flight): held, but not the one that ends the scope. */
	otherTurn: boolean;
	/** The core asked to release it while a turn ran: it goes when that turn ends. */
	clearAtEnd: boolean;
	expiry?: ReturnType<typeof setTimeout>;
}

const STATE = Symbol.for("momo.gui-bridge.turn-scope");
const holder = globalThis as Record<symbol, { held?: HeldScope } | undefined>;
holder[STATE] ??= {};
const state = holder[STATE];

/** A start refused because the main agent works now: the core reports the Look around as not started. */
export class TurnScopeBusy extends Error {
	readonly code = "busy";
}

/** The scope this omp's turns run under now, if any. */
export function turnScope(): { scope: string; bot: string; phase: HeldScope["phase"] } | undefined {
	const held = state.held;
	return held && { scope: held.scope, bot: held.bot, phase: held.phase };
}

function release(): void {
	if (state.held?.expiry) clearTimeout(state.held.expiry);
	state.held = undefined;
}

function tokenOf(value: unknown): string {
	if (typeof value !== "string" || !/^[0-9a-f]{16,128}$/.test(value)) throw new Error("turn scope needs its token");
	return value;
}

/**
 * Holds this omp to the scope `params` names (`{scope, bot, token}`) and runs `deliver`, which sends the wake-up that
 * starts its turn, in the same step: refused while the main agent works (`streaming`) or another scope holds, and
 * released again when `deliver` throws.
 */
export function startScopedTurn(params: unknown, streaming: boolean, deliver: () => void): { scope: string } {
	const { scope, bot, token } = (params ?? {}) as { scope?: unknown; bot?: unknown; token?: unknown };
	if (scope !== READ_ONLY_LOOK_AROUND || POLICY.scope !== READ_ONLY_LOOK_AROUND)
		throw new Error(`unknown turn scope: ${String(scope)}`);
	if (typeof bot !== "string" || !bot) throw new Error("turn scope needs its bot");
	const checked = tokenOf(token);
	if (state.held) throw new TurnScopeBusy("Another Look around holds this chat.");
	if (streaming) throw new TurnScopeBusy("This chat is in a turn, which a read-only look never joins.");
	const held: HeldScope = { scope, bot, token: checked, phase: "starting", otherTurn: false, clearAtEnd: false };
	state.held = held;
	held.expiry = setTimeout(() => {
		if (state.held !== held || held.phase !== "starting") return;
		if (held.otherTurn) held.clearAtEnd = true;
		else release();
	}, STARTING_MS);
	(held.expiry as { unref?: () => void }).unref?.();
	try {
		deliver();
	} catch (error) {
		release();
		throw error;
	}
	return { scope };
}

/**
 * The core's release of the scope its `token` names. `{released: true}` once nothing holds this omp for it (a scope
 * already gone included); `{released: false}` while a turn runs, which releases it when it ends. Another token, or
 * none, is refused: only the run that holds the scope lets it go.
 */
export function clearScopedTurn(params: unknown, streaming: boolean): { released: boolean } {
	const token = tokenOf((params as { token?: unknown } | undefined)?.token);
	const held = state.held;
	if (!held) return { released: true };
	if (held.token !== token) throw new Error("turn scope token mismatch: this chat is held by another run");
	if (streaming || held.phase === "running") {
		held.clearAtEnd = true;
		return { released: false };
	}
	release();
	return { released: true };
}

/** The main agent's turn hooks (`before_agent_start`, `agent_start`, `agent_end`); a subagent's leave it alone. */
export function noteMainTurn(event: "before_agent_start" | "agent_start" | "agent_end", terminal = true): void {
	const held = state.held;
	if (!held) return;
	if (event === "before_agent_start") {
		// A prompt's turn (stock's idle mail wake runs no `before_agent_start`): not the wake-up's own.
		if (held.phase === "starting") held.otherTurn = true;
		return;
	}
	if (event === "agent_start") {
		if (held.phase === "starting" && !held.otherTurn) {
			held.phase = "running";
			if (held.expiry) clearTimeout(held.expiry);
		}
		return;
	}
	if (!terminal) return;
	if (held.phase === "running" || held.clearAtEnd) release();
	else held.otherTurn = false;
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

/** Whether `command` is one of the policy's read-only commands: its start, the words it requires, no refused one. */
export function readOnlyCommand(command: string): boolean {
	const words = plainWords(command);
	if (!words) return false;
	const listed = POLICY.shellCommands.find(
		({ prefix }) => words.length >= prefix.length && prefix.every((want, i) => words[i] === want),
	);
	if (!listed) return false;
	const rest = words.slice(listed.prefix.length);
	return (
		listed.requires.every(required => rest.includes(required)) &&
		!rest.some(word => POLICY.shellArgsRefused.some(refused => word === refused || word.startsWith(`${refused}=`)))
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
interface ToolCallHost {
	on(
		event: "tool_call",
		handler: (event: { toolName: string; input?: unknown }) => { block: true; reason: string } | undefined,
	): void;
	on(event: "before_agent_start" | "agent_start", handler: (event: unknown, ctx: AgentContext) => undefined): void;
	on(event: "agent_end", handler: (event: { isTerminal?: boolean } | undefined, ctx: AgentContext) => void): void;
}

const guarded = new WeakSet<object>();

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
	pi.on("before_agent_start", (_event, ctx) => {
		if (main(ctx)) noteMainTurn("before_agent_start");
		return undefined;
	});
	pi.on("agent_start", (_event, ctx) => {
		if (main(ctx)) noteMainTurn("agent_start");
		return undefined;
	});
	pi.on("agent_end", (event, ctx) => {
		if (main(ctx)) noteMainTurn("agent_end", event?.isTerminal !== false);
	});
}
