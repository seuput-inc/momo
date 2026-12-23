/**
 * Momo's own per-turn system-prompt sections (reply language, profile, reply style, visuals, pstack, ECC, the
 * shared checkout rules, …). Stock keeps what `before_agent_start` added only while a turn runs (its per-turn
 * override is dropped when the turn ends, and a rebuild of the base prompt replaces it), so `session.systemPrompt`
 * lacks them before the first turn and again after a rebuild.
 *
 * Every mode registers its section here, and one function, `withTurnSections`, applies them all, in install order,
 * with one "append if missing" rule, for every way a turn's prompt is built: a prompt (the one `before_agent_start`
 * hook each session's extension gets), a turn stock's restore continues (`keepSectionsOnRestore`, no prompt runs the
 * hook there) and the context inspector (context-inspect.ts). The sections read the session through stock's own
 * extension context (`sectionContext`), the one a prompt's hook gets. On 27 Oct 2026 a restored turn built its prompt
 * another way than a prompt did, and every revived subagent lost the sections and its prompt cache.
 *
 * No omp imports (not even types): the GUI's vitest installs it on a fake `pi`.
 */
import { AsyncLocalStorage } from "node:async_hooks";
import { noteSlowSpot } from "./turn-stages-core";

/** One journal entry as a section reads it. */
export interface JournalEntry {
	type?: unknown;
	customType?: unknown;
	data?: unknown;
}

/** The slice of omp's extension context a section may read. */
export interface PromptSectionContext {
	sessionManager: { getBranch(): readonly JournalEntry[] };
	agent: { kind: string };
	/** The session's working folder (stock's `ExtensionContext.cwd`). */
	cwd?: string;
}

/** The instruction to append for this session, or undefined for none. `prompt` is the request this turn starts with (a person's text or a subagent's assignment); absent for the inspector and a restored turn. */
export type PromptSection = (ctx: PromptSectionContext, prompt?: string) => string | undefined;

/** A session whose sections are read: stock's `AgentSession` (its extension context, else its own journal). */
export interface SectionSession {
	readonly sessionManager: PromptSectionContext["sessionManager"];
	readonly extensionRunner?: { createContext(): PromptSectionContext };
}

/** The slice of omp's ExtensionAPI a section registers on. */
export interface PromptSectionHost {
	on(
		event: "before_agent_start",
		handler: (
			event: { systemPrompt: string[]; prompt?: string },
			ctx: PromptSectionContext,
		) => { systemPrompt: string[] } | undefined,
	): void;
}

/** By id, in first-install order: a subagent rebinding re-runs `install` and replaces its own entry in place. */
const sections = new Map<string, PromptSection>();
/** The hosts (each session's extension `pi`) the one `before_agent_start` hook is on. */
const hooked = new WeakSet<PromptSectionHost>();
// Queued input can run before_agent_start in the restored loop's async context,
// before message_start or a new agent_start would give the restore hook notice.
const promptStarts = new WeakMap<PromptSectionContext["sessionManager"], symbol>();

/** One assembly per live session. Sections still run each time to pick up
 * setting, journal and per-request changes before reusing any result. */
const lastAssembly = new WeakMap<
	PromptSectionContext["sessionManager"],
	{ base: readonly string[]; instructions: readonly string[]; result?: readonly string[] }
>();

function sameParts(a: readonly string[], b: readonly string[]): boolean {
	return a.length === b.length && a.every((part, i) => part === b[i]);
}

/** Compare whole lines, including a block embedded in stock's larger prompt. Keep
 * the original bytes for the provider and for stock's source offsets. */
function comparisonBlock(text: string): string {
	const trimmed = text.trim();
	return trimmed.includes("\r") ? trimmed.replaceAll("\r\n", "\n") : trimmed;
}

function carriesBlock(part: string, block: string): boolean {
	if (part.length === block.length) return part === block;
	for (let at = part.indexOf(block); at !== -1; at = part.indexOf(block, at + 1)) {
		const end = at + block.length;
		if ((at === 0 || part[at - 1] === "\n") && (end === part.length || part[end] === "\n")) return true;
	}
	return false;
}

/** One copy on the first addition, none when every section is already present. */
export function appendIfMissing(parts: readonly string[], ...instructions: (string | undefined)[]): readonly string[] {
	let blocks: string[] | undefined;
	let next: string[] | undefined;
	for (const instruction of instructions) {
		const block = instruction && comparisonBlock(instruction);
		if (!instruction || !block) continue;
		blocks ??= parts.map(comparisonBlock);
		if (blocks.some(part => carriesBlock(part, block))) continue;
		blocks.push(block);
		next ??= [...parts];
		next.push(instruction);
	}
	return next ?? parts;
}

/** Registers `section` under `id`, and the hook that applies every section to `host`'s prompts. Called by each mode's `install`. */
export function registerPromptSection(host: PromptSectionHost, id: string, section: PromptSection): void {
	sections.set(id, section);
	if (hooked.has(host)) return;
	hooked.add(host);
	host.on("before_agent_start", (event, ctx) => {
		promptStarts.set(ctx.sessionManager, Symbol());
		const started = performance.now();
		const next = withTurnSections(
			event.systemPrompt,
			ctx,
			typeof event.prompt === "string" ? event.prompt : undefined,
		);
		if (ctx.agent.kind === "main") noteSlowSpot("sectionsMs", performance.now() - started);
		return next === event.systemPrompt ? undefined : { systemPrompt: [...next] };
	});
}

/**
 * The prompt a turn of this session sends: `parts` plus every registered section that applies and is not already in
 * it. A section that throws is left out of this turn, as stock leaves out a failing handler's result.
 */
export function withTurnSections(
	parts: readonly string[],
	ctx: PromptSectionContext,
	prompt?: string,
): readonly string[] {
	const instructions: string[] = [];
	for (const section of sections.values()) {
		try {
			const instruction = section(ctx, prompt);
			if (instruction) instructions.push(instruction);
		} catch {
			// A failing mode must not hide the others.
		}
	}
	const cached = lastAssembly.get(ctx.sessionManager);
	if (cached && sameParts(cached.base, parts) && sameParts(cached.instructions, instructions)) {
		return cached.result ?? parts;
	}
	const result = appendIfMissing(parts, ...instructions);
	// Stock can reuse a mutable base array. Snapshot its entries and only own
	// the array we actually created.
	lastAssembly.set(ctx.sessionManager, {
		base: [...parts],
		instructions,
		result: result === parts ? undefined : Object.freeze(result),
	});
	return result;
}

/** What `session`'s sections read: stock's extension context (its folder, its agent), the one a prompt's hook gets. */
export function sectionContext(session: SectionSession): PromptSectionContext {
	return (
		session.extensionRunner?.createContext() ?? { sessionManager: session.sessionManager, agent: { kind: "main" } }
	);
}

/** The slice of a stock `AgentSession` a turn its restore continues gets the sections through. */
interface RestoringSession extends SectionSession {
	readonly baseSystemPrompt: string[];
	waitForIdle(): Promise<void>;
	/** The prompt the agent holds now (stock's getter over `agent.state.systemPrompt`). */
	readonly systemPrompt: string[];
	readonly agent: {
		setSystemPrompt(prompt: string[]): void;
		addBeforeModelCallHook(hook: () => void): () => void;
		subscribe(listener: (event: { type: string }) => void): () => void;
	};
}

// A scheduled continue inherits the restore's async context. An unrelated prompt on the same agent does not.
const restoring = new AsyncLocalStorage<symbol>();
const RESTORE_WRAPPED = Symbol.for("momo.prompt-sections.restoreInterruptedTurn");

/**
 * Wraps `restoreInterruptedTurn` on stock's `AgentSession` prototype once (the session and every subagent stock's
 * restore revives share the class), so the turn it continues sends the sections a prompt of that session would.
 * Stock runs `before_agent_start` for a prompt only: its restore goes on with `agent.continue()` over the base prompt
 * (a revived subagent's replay of the hook, `reason: "revive"`, is discarded), so on 27 Oct 2026 every revived
 * subagent's first request lacked them and its prompt prefix changed. The prompt is set only at the restored turn's model
 * calls, from the session's own extension context; a restore that continues nothing keeps the prompt it had.
 * Stock's arguments pass through as given: omp 19.6's restore takes the subagents that go on as background jobs
 * (`continuing`, absent from 19.2), and without them it would neither tell the agent so nor hold back their batch's
 * replay.
 */
export function keepSectionsOnRestore(proto: object): void {
	const target = proto as Record<string | symbol, unknown>;
	const restore = target.restoreInterruptedTurn;
	if (target[RESTORE_WRAPPED] || typeof restore !== "function") return;
	target[RESTORE_WRAPPED] = restore;
	target.restoreInterruptedTurn = async function restoreInterruptedTurn(
		this: RestoringSession,
		...args: unknown[]
	): Promise<boolean> {
		const base = this.baseSystemPrompt;
		const ctx = sectionContext(this);
		const parts = withTurnSections(base, ctx);
		if (parts === base) return restore.apply(this, args);
		const turn = Symbol();
		const start = promptStarts.get(ctx.sessionManager);
		const superseded = () => restoring.getStore() !== turn || promptStarts.get(ctx.sessionManager) !== start;
		const instructions = parts.slice(base.length);
		let applied: { previous: string[]; prompt: string[] } | undefined;
		let unsubscribe: (() => void) | undefined;
		let detached = false;
		const releasePrompt = () => {
			// Never overwrite a new prompt installed by stock or another turn.
			if (applied && this.systemPrompt === applied.prompt) this.agent.setSystemPrompt(applied.previous);
			applied = undefined;
		};
		const detach = () => {
			if (detached) return;
			detached = true;
			removeHook();
			unsubscribe?.();
			releasePrompt();
		};
		// Apply after stock's reconcileHead, never while a continuation is only scheduled.
		const removeHook = this.agent.addBeforeModelCallHook(() => {
			if (superseded()) return detach();
			const previous = this.systemPrompt;
			const next = appendIfMissing(previous, ...instructions);
			if (next === previous) return;
			applied = { previous, prompt: [...next] };
			this.agent.setSystemPrompt(applied.prompt);
		});
		try {
			unsubscribe = this.agent.subscribe(event => {
				// agent_end closes one loop. Recovery may still continue this turn after retry or compaction.
				if (event.type === "agent_end") releasePrompt();
				if (event.type === "agent_start" && superseded()) detach();
			});
			const continued: boolean = await restoring.run(turn, () => restore.apply(this, args));
			// Session idle drains retries and post-prompt tasks, including skips without an agent_end.
			if (continued) void this.waitForIdle().then(detach, detach);
			else detach();
			return continued;
		} catch (error) {
			detach();
			throw error;
		}
	};
}
