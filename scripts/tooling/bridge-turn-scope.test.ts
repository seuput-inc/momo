/**
 * gui-bridge turn-scope.ts: a bot's memory upkeep holds every bind's tool calls to reading, from the core's `start` (the
 * scope and the wake-up's own turn in one step through stock `promptCustomMessage`, refused while the chat works or a
 * prompt is being set up, never steered into another turn) until that turn's terminal `agent_end` (stock's
 * `willContinue: true` is not one). The core asks by its token how the turn stands and how it ended, and stops that
 * token's turn alone. The cases are the core's
 * (`permission_scope_cases.json`), so the omp bridge and the core refuse the same calls.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import CASES from "../../native/momo/crates/agent/src/agent/permission_scope_cases.json" with { type: "json" };
import DELETES from "../../native/momo/crates/agent/src/agent/shell_delete_cases.json" with { type: "json" };
import { methods } from "../../resources/gui-bridge/agent-control";
import {
	clearScopedTurn,
	installTurnScopeGuard,
	MEMORY_UPKEEP,
	startScopedTurn,
	TURN_SCOPE_START,
	TURN_SCOPE_STOP,
	TurnScopeBusy,
	terminalEnd,
	toolRefusal,
	turnScope,
} from "../../resources/gui-bridge/turn-scope";
import { toolCommandSession } from "./test-tool-commands";

vi.mock("../../resources/gui-bridge/omp/pi-coding-agent/tools/shell-tokenize", () => import("./test-tool-commands"));

type Handler = (event: unknown, ctx?: unknown) => unknown;
type Call = { toolName: string; input?: unknown };
type BridgeEnv = Parameters<NonNullable<(typeof methods)[string]>>[1];

const TOKEN = "0123456789abcdef0123456789abcdef";
const OTHER = "fedcba9876543210fedcba9876543210";
const MAIN = { agent: { kind: "main" } };
const SUB = { agent: { kind: "task" } };

type Refusal = { block: true; reason: string } | undefined;

/** One extension instance: its tool guard and the turn events stock would send it; `session`: the main agent's. */
function bind(session?: unknown) {
	const handlers = new Map<string, Handler>();
	const registry = { global: () => ({ get: (id: string) => (id === "main" ? { session } : undefined) }) };
	installTurnScopeGuard({
		on: (event: string, handler: Handler) => handlers.set(event, handler),
		...(session === undefined ? {} : { pi: { MAIN_AGENT_ID: "main", AgentRegistry: registry } }),
	} as unknown as Parameters<typeof installTurnScopeGuard>[0]);
	const fire = (event: string, payload: unknown = {}, ctx: unknown = MAIN) => handlers.get(event)?.(payload, ctx);
	return {
		call: (call: Call) => fire("tool_call", call) as Refusal,
		/** The guard's answer once settled: a `bash` line of tool commands waits for stock's tokenizer. */
		settled: (call: Call) => Promise.resolve(fire("tool_call", call) as Refusal | Promise<Refusal>),
		start: (ctx: unknown = MAIN) => fire("agent_start", {}, ctx),
		end: (event: Record<string, unknown> = {}, ctx: unknown = MAIN) => fire("agent_end", event, ctx),
	};
}

it("protects shell roots outside memory upkeep and leaves named app and external folder cleanup alone", () => {
	const { call } = bind();
	for (const toolName of ["bash", "run_command"]) {
		for (const command of DELETES.blocked) expect(call({ toolName, input: { command } })?.block, command).toBe(true);
		for (const command of DELETES.allowed) expect(call({ toolName, input: { command } }), command).toBeUndefined();
	}
});

class AgentBusyError extends Error {
	override name = "AgentBusyError";
}

/**
 * Stock's `AgentSession` as the start handler meets it: `promptCustomMessage` with no streaming behavior admits a turn
 * at once (`onPromptAdmitted`) and settles when it is over, or throws `AgentBusyError` when a turn started first.
 */
function stock(options: { streaming?: boolean; admitted?: boolean; raceLost?: boolean; deferAdmit?: boolean } = {}) {
	const ended = Promise.withResolvers<boolean>();
	const prompted: { message: unknown; options: Record<string, unknown> }[] = [];
	const sendMessage = vi.fn();
	const abort = vi.fn(async () => undefined);
	let admit: (() => void) | undefined;
	const session = {
		abort,
		isStreaming: options.streaming ?? false,
		hasAdmittedSubmission: options.admitted ?? false,
		messages: [],
		agent: {},
		sessionManager: { getEntries: () => [], getBranch: () => [] },
		sendMessage,
		promptCustomMessage: (message: unknown, opts: Record<string, unknown>) => {
			prompted.push({ message, options: opts });
			if (options.raceLost) return Promise.reject(new AgentBusyError("busy"));
			admit = opts.onPromptAdmitted as () => void;
			if (!options.deferAdmit) admit();
			return ended.promise;
		},
	};
	const env = { session: () => session } as unknown as BridgeEnv;
	return {
		env,
		prompted,
		sendMessage,
		abort,
		admit: () => admit?.(),
		turnOver: () => ended.resolve(true),
		/** Stock's prompt failed after its admission (a usage preflight, the prompt's setup), before any turn started. */
		failed: (error: Error) => ended.reject(error),
	};
}

const upkeep = (token = TOKEN) => ({ scope: MEMORY_UPKEEP, bot: "bot1", token });
let wakes = 0;
const wake = (token = TOKEN, id = `wake-${++wakes}`) => ({
	...upkeep(token),
	content: "memory upkeep",
	details: { id, turnScope: MEMORY_UPKEEP },
});
const write: Call = { toolName: "write", input: { path: "a.txt", content: "x" } };
const start = methods[TURN_SCOPE_START] as (params: unknown, env: BridgeEnv) => Promise<unknown>;
const stop = methods[TURN_SCOPE_STOP] as (params: unknown, env: BridgeEnv) => Promise<{ stopped: boolean }>;

afterEach(() => {
	// Whatever a test left held goes with its turn's terminal end.
	const main = bind();
	main.start();
	main.end();
	expect(turnScope()).toBeUndefined();
});

describe("the read-only memory upkeep policy", () => {
	it("allows the core's read and memory upkeep cases and refuses every other one, naming the scope", () => {
		expect(CASES.length).toBeGreaterThan(60);
		for (const { tool, input, allowed } of CASES) {
			const reason = toolRefusal(tool, input);
			expect(reason === undefined, `${tool} ${JSON.stringify(input)}: ${reason}`).toBe(allowed);
			if (reason) expect(reason).toContain(MEMORY_UPKEEP);
		}
	});

	it("lets lsp query but never rename, apply a code action, send a raw request or take an unknown action", () => {
		for (const action of ["definition", "references", "hover", "diagnostics", "symbols", "type_definition"])
			expect(toolRefusal("lsp", { action, file: "a.ts", line: 1 })).toBeUndefined();
		for (const input of [
			{ action: "rename", new_name: "g" },
			{ action: "rename_file", new_name: "b.ts" },
			{ action: "code_actions", apply: true },
			{ action: "request", payload: "{}" },
			{ action: "format" },
			{ action: "hover", apply: true },
			{},
		])
			expect(toolRefusal("lsp", input), JSON.stringify(input)).toContain("lsp");
	});

	it("takes git's safe options only before its subcommand, and only whole listed options before `--`", () => {
		const safe = "git --no-optional-locks -c core.fsmonitor=false -c diff.external=";
		for (const command of [
			`${safe} status`,
			`${safe} diff --no-textconv --no-ext-diff -- README.md`,
			`${safe} log --oneline --max-count=5 --no-ext-diff --no-textconv --no-show-signature`,
		])
			expect(toolRefusal("bash", { command }), command).toBeUndefined();
		for (const command of [
			"git status",
			"git status -- --no-optional-locks",
			"git status --no-optional-locks -c core.fsmonitor=false -c diff.external=",
			"git --no-optional-locks -c core.fsmonitor=false status",
			"git -c diff.external=/tmp/x diff",
			`${safe} -c core.pager=x status`,
			`${safe} diff --no-textconv -- --no-ext-diff README.md`,
			`${safe} diff --no-ext-diff --no-textconv --ext`,
			`${safe} diff --no-ext-diff --no-textconv --text`,
			`${safe} diff --no-ext-diff --no-textconv --unknown`,
			`${safe} diff --no-ext-diff --no-textconv -X`,
			`${safe} log --no-ext-diff --no-textconv`,
			`${safe} status --git-dir=/tmp/x`,
			`${safe} status "a & calc"`,
			`${safe} status 'a | calc'`,
			`${safe} status %COMSPEC%`,
			`${safe} status ^& calc`,
		])
			expect(toolRefusal("run_command", { command }), command).toContain("diff.external=");
	});
});

describe("a memory upkeep's start", () => {
	it("starts the wake-up's own turn through stock's prompt with no streaming behavior, so it is never a steer", async () => {
		const tab = stock();
		await expect(start(wake(), tab.env)).resolves.toEqual({ scope: MEMORY_UPKEEP });
		expect(tab.prompted).toHaveLength(1);
		expect(tab.prompted[0]?.options).not.toHaveProperty("streamingBehavior");
		expect(tab.prompted[0]?.options).not.toHaveProperty("deliverAs");
		expect(tab.prompted[0]?.message).toMatchObject({ customType: "momo.mail", details: { id: `wake-${wakes}` } });
		expect(tab.sendMessage).not.toHaveBeenCalled();
		expect(turnScope()).toMatchObject({ phase: "running" });
	});

	it("is refused, with nothing sent, while the chat works or a prompt is being set up", async () => {
		for (const tab of [stock({ streaming: true }), stock({ admitted: true })]) {
			await expect(start(wake(), tab.env)).rejects.toBeInstanceOf(TurnScopeBusy);
			expect(tab.prompted).toHaveLength(0);
			expect(turnScope()).toBeUndefined();
		}
	});

	it("is refused when a person's turn started first while it was handed over, never steered into that turn", async () => {
		const tab = stock({ raceLost: true });
		await expect(start(wake(TOKEN, "wake-raced"), tab.env)).rejects.toMatchObject({ code: "busy" });
		expect(tab.sendMessage).not.toHaveBeenCalled();
		expect(turnScope()).toBeUndefined();
		// The person's turn runs with its own permissions.
		expect(bind().call(write)).toBeUndefined();
		// The same wake-up may be sent again later: it was never kept as delivered.
		await expect(start(wake(TOKEN, "wake-raced"), stock().env)).resolves.toEqual({ scope: MEMORY_UPKEEP });
	});

	it("never starts beside another scope, an unknown one or without its token", async () => {
		await start(wake(), stock().env);
		await expect(start(wake(OTHER), stock().env)).rejects.toBeInstanceOf(TurnScopeBusy);
		expect(() => startScopedTurn({ ...upkeep(), token: "short" }, false, async () => true)).toThrow(/token/);
		expect(() => startScopedTurn({ ...upkeep(OTHER), scope: "anything_goes" }, false, async () => true)).toThrow(
			/unknown turn scope/,
		);
	});
});

describe("a memory upkeep's scope", () => {
	it("holds every bind's tools through its turn's continuations and lets go at its terminal end", async () => {
		const main = bind();
		const subagent = bind();
		expect(main.call(write)).toBeUndefined();
		await start(wake(), stock().env);
		main.start();
		for (const guard of [main, subagent]) {
			expect(guard.call(write)?.block).toBe(true);
			expect(guard.call({ toolName: "momo_session_open", input: {} })?.block).toBe(true);
			expect(guard.call({ toolName: "read", input: { path: "README.md" } })).toBeUndefined();
			expect(guard.call({ toolName: "momo_bot", input: { action: "memory_tidy" } })).toBeUndefined();
		}
		// A subagent's turn ending is not the memory upkeep's.
		main.end({}, SUB);
		expect(main.call(write)?.block).toBe(true);
		// Stock's auto-retry and compaction continuations end the loop with `willContinue: true`: the run goes on.
		main.end({ willContinue: true });
		expect(main.call(write)?.block).toBe(true);
		main.end({ willContinue: true, awaitingAsyncWork: true });
		expect(main.call(write)?.block).toBe(true);
		expect(clearScopedTurn({ token: TOKEN })).toEqual({ released: false });
		// The terminal end, `willContinue: false` or none.
		main.end({ willContinue: false });
		expect(main.call(write)).toBeUndefined();
		expect(clearScopedTurn({ token: TOKEN })).toEqual({ released: true, end: { status: "ended" } });
		// The chat's next turn runs freely.
		main.start();
		expect(main.call(write)).toBeUndefined();
	});

	it("lets the scope's Momo tools run as stock's mounted bash commands, each command held to its own action", async () => {
		const lines = [
			"momo_bot --action memory_tidy",
			"momo_item --action list",
			"momo_bot --action memory_tidy && momo_item --action show",
			"momo_session_open --folder /x",
			"momo_bot --action memory_tidy && gui_visualize --x 1",
		];
		const main = bind(toolCommandSession(lines, ["momo_bot", "momo_item", "momo_session_open", "gui_visualize"]));
		await start(wake(), stock().env);
		main.start();
		const bash = (command: string) => main.settled({ toolName: "bash", input: { command } });
		for (const command of lines.slice(0, 3)) expect(await bash(command), command).toBeUndefined();
		for (const command of [
			...lines.slice(3),
			"momo_bot --action memory_tidy && rm -rf MEMORY.md",
			"momo_bot --action memory_tidy > MEMORY.md",
		])
			expect((await bash(command))?.reason, command).toContain(MEMORY_UPKEEP);
		// Each command comes back as its own call, held to its action.
		expect(main.call({ toolName: "momo_bot", input: { action: "memory_tidy" } })).toBeUndefined();
		expect(main.call({ toolName: "momo_bot", input: { action: "create" } })?.block).toBe(true);
		main.end();
		expect(await bash("momo_session_open --folder /x")).toBeUndefined();
	});

	it("reads stock's end the way stock means it", () => {
		expect(terminalEnd({})).toBe(true);
		expect(terminalEnd(undefined)).toBe(true);
		expect(terminalEnd({ willContinue: false })).toBe(true);
		expect(terminalEnd({ willContinue: true })).toBe(false);
		expect(terminalEnd({ isTerminal: false })).toBe(false);
	});

	it("answers the core for its own token alone, and a clear never lifts a running turn's scope", async () => {
		const main = bind();
		await start(wake(), stock().env);
		main.start();
		// Another run's token (an older run's late question): nothing of this run's is touched.
		expect(clearScopedTurn({ token: OTHER })).toEqual({ released: true });
		expect(() => clearScopedTurn({})).toThrow(/token/);
		// The core's own token while its turn runs (a stop's clear before the abort finished): held until the end.
		expect(clearScopedTurn({ token: TOKEN })).toEqual({ released: false });
		expect(main.call(write)?.block).toBe(true);
		main.end({
			messages: [{ role: "user" }, { role: "assistant", stopReason: "error", errorMessage: "rate limited" }],
		});
		expect(main.call(write)).toBeUndefined();
		// How it ended is the last assistant message's.
		expect(clearScopedTurn({ token: TOKEN })).toEqual({
			released: true,
			end: { status: "ended", stopReason: "error", error: "rate limited" },
		});
	});

	it("lets go of an admitted wake-up whose turn never started once stock's prompt settled", async () => {
		const main = bind();
		const tab = stock();
		await start(wake(), tab.env);
		expect(main.call(write)?.block).toBe(true);
		tab.turnOver();
		await vi.waitFor(() => expect(turnScope()).toBeUndefined());
		// Never a success: the core fails the run.
		expect(clearScopedTurn({ token: TOKEN })).toEqual({
			released: true,
			end: { status: "failed", error: "The upkeep turn ended before it started." },
		});
	});

	it("reports a wake-up whose prompt failed after its admission, before agent_start, as failed", async () => {
		const main = bind();
		const tab = stock();
		await start(wake(), tab.env);
		tab.failed(new Error("Usage limit reached"));
		await vi.waitFor(() => expect(turnScope()).toBeUndefined());
		expect(main.call(write)).toBeUndefined();
		expect(clearScopedTurn({ token: TOKEN })).toEqual({
			released: true,
			end: { status: "failed", error: "Usage limit reached" },
		});
	});
});

describe("a memory upkeep's stop", () => {
	it("aborts its admitted turn before stock said busy, and it ends as stopped", async () => {
		const main = bind();
		const tab = stock();
		await start(wake(), tab.env);
		await expect(stop({ token: TOKEN }, tab.env)).resolves.toEqual({ stopped: true });
		expect(tab.abort).toHaveBeenCalledTimes(1);
		// Stock's abort ends the admitted prompt with no turn started.
		tab.turnOver();
		await vi.waitFor(() => expect(turnScope()).toBeUndefined());
		expect(main.call(write)).toBeUndefined();
		expect(clearScopedTurn({ token: TOKEN })).toEqual({ released: true, end: { status: "stopped" } });
	});

	it("aborts a wake-up stopped while stock admits it, and its turn if it starts after all", async () => {
		const main = bind();
		const tab = stock({ deferAdmit: true });
		const started = start(wake(), tab.env);
		await expect(stop({ token: TOKEN }, tab.env)).resolves.toEqual({ stopped: true });
		expect(tab.abort).not.toHaveBeenCalled();
		tab.admit();
		await started;
		await vi.waitFor(() => expect(tab.abort).toHaveBeenCalledTimes(1));
		const ctxAbort = vi.fn();
		main.start({ ...MAIN, abort: ctxAbort });
		expect(ctxAbort).toHaveBeenCalledTimes(1);
		main.end({ messages: [{ role: "assistant", stopReason: "aborted" }] });
		expect(clearScopedTurn({ token: TOKEN })).toEqual({ released: true, end: { status: "stopped" } });
	});

	it("never aborts a turn that is not its token's: another run's, or a person's after the memory upkeep ended", async () => {
		const main = bind();
		const tab = stock();
		await start(wake(), tab.env);
		main.start();
		await expect(stop({ token: OTHER }, tab.env)).resolves.toEqual({ stopped: false });
		main.end();
		// The person's own turn runs in the same chat now: the memory upkeep's late stop touches nothing.
		main.start();
		await expect(stop({ token: TOKEN }, tab.env)).resolves.toEqual({ stopped: false });
		expect(tab.abort).not.toHaveBeenCalled();
		expect(main.call(write)).toBeUndefined();
		expect(clearScopedTurn({ token: TOKEN })).toEqual({ released: true, end: { status: "ended" } });
		main.end();
		await expect(stop({}, tab.env)).rejects.toThrow(/token/);
	});

	it("keeps a started turn held when stock's prompt settles before its terminal end", async () => {
		const main = bind();
		const tab = stock();
		await start(wake(), tab.env);
		main.start();
		main.end({ willContinue: true });
		tab.turnOver();
		await new Promise(resolve => setTimeout(resolve, 0));
		expect(main.call(write)?.block).toBe(true);
		main.start();
		main.end();
		expect(main.call(write)).toBeUndefined();
	});
});
