/**
 * A bot's chat (rules: bots-core.ts; contracts: bots-contracts.ts; the bots themselves are the core's agent control,
 * control-tools.md › Bots, items and rooms). Main hands every bot chat it sees its payload (`agent_control.bot`: the
 * bot, its open items, what waits on the owner, its other chats at work) whenever that changed; this module
 * - keeps the newest payload as a journal entry (`momo.bot`), so a restarted omp still knows it is a bot,
 * - adds the `momo-bot` section (who it is, its rules, its `SOUL.md`, and in a first-run home chat the first-run
 *   rules) to the main agent's prompts: the same text turn after turn while the name, folder, first run and soul stay,
 * - appends the session host's clock to each new prompt (ordinary chats too), sharing the hidden message with the
 *   bot digest when it changes and with the owner reminder every fifth typed turn,
 * - answers what the branch says for the core's first run (`BotChatFacts`: the owner's turns, whether a turn runs,
 *   what became of the kickoff the call names),
 * - holds the chat to the host MCP servers its owner allows (`hostMcp`, extensions/mcp-bot-scope.ts): the scope the
 *   spawn carried (index.ts) or a payload's drops the rest from the session (a payload's before it is answered); until
 *   the core said one, the newest one the journal kept counts, read from the live branch as soon as this module loads
 *   (after stock's boot `session_start`) and again before each turn; a `tool_call` guard refuses any call that reaches
 *   one of them anyway (a subagent's, an eval cell's or a tool command's call included).
 */
import { randomUUID } from "node:crypto";
import { type BotReceipt, botReceipt, hasBotReceipt, mainApprovalMode } from "../agent-control";
import { armContextHook, type ContextHookHost, installContextHook } from "../context-hook";
import { guardBotMcpScope } from "../extensions/mcp-bot-guard";
import { botMcpScope, botMcpScopeTold, setBotMcpScope } from "../extensions/mcp-bot-scope";
import { guard } from "../health";
import { type JournalEntry, type PromptSectionHost, registerPromptSection } from "../prompt-sections";
import { turnClock } from "../turn-clock";
import { turnScope } from "../turn-scope";
import { readBotFile } from "./bot-files";
import { setBotTitleHome } from "./bot-home-title";
import { guardBotWrites, holdBotFolder } from "./bot-write-guard";
import {
	BOT_ENTRY,
	BOT_HOME_PERSIST,
	BOT_METHOD,
	BOT_NOTE_TYPE,
	BOT_SECTION_ID,
	type BotContext,
	type BotHomeManager,
	botHomeOf,
	requireBotHome,
	SOUL_FILE,
} from "./bots-contracts";
import {
	type BotSnapshot,
	botNote,
	botScope,
	botSection,
	chatFacts,
	latestBot,
	parseBotContext,
	sameBot,
} from "./bots-core";
import BUDGETS from "./context-compiler.json" with { type: "json" };
import { boundEnv, record } from "./shared";

/** The slice of omp's ExtensionAPI this module uses (no omp imports, like prompt-sections.ts). */
type BotHost = {
	on(
		event: "before_agent_start",
		handler: (
			event: { prompt?: string; systemPrompt: string[] },
			ctx: WorkContext,
		) => Promise<{ message: Record<string, unknown> } | undefined>,
	): void;
	on(
		event: "session_compact" | "session_start" | "session_switch" | "session_branch" | "session_tree",
		handler: (event: unknown, ctx: WorkContext) => void,
	): void;
	on(
		event: "tool_call",
		handler: (event: { toolName: string; input?: unknown }) => Promise<{ block: true; reason: string } | undefined>,
	): void;
	pi: { AgentRegistry: { global(): { get(id: string): { session: unknown } | undefined } }; MAIN_AGENT_ID: string };
} & PromptSectionHost &
	ContextHookHost;

/** Makes the session's connections match the scope just set (the MCP module loads stock, so only when one is in play). */
async function enforceScope(session: unknown, widened: boolean): Promise<void> {
	if (botMcpScope() === null && !widened) return;
	const { applyBotMcpScope } = await import("../extensions/mcp");
	await applyBotMcpScope(session as Parameters<typeof applyBotMcpScope>[0], widened);
}

/**
 * Holds this omp to the core's `hostMcp`: the scope is set before anything awaits (the `tool_call` guard refuses by it
 * at once), then the connections follow.
 */
async function applyScope(session: unknown, hostMcp: readonly string[] | null): Promise<void> {
	const { widened } = setBotMcpScope(hostMcp);
	await enforceScope(session, widened);
}

/** The main session's live branch, readable from the moment stock built it. */
function mainBranch(pi: BotHost): readonly JournalEntry[] | undefined {
	const session = pi.pi.AgentRegistry.global().get(pi.pi.MAIN_AGENT_ID)?.session as
		| { sessionManager?: { getBranch?(): readonly JournalEntry[] } }
		| undefined;
	return session?.sessionManager?.getBranch?.();
}

/**
 * Until the core said this omp's scope, the newest one `branch` kept stands for it (a restarted bot chat whose spawn
 * carried none). Set at once; `connect`: also make the connections follow, in the background.
 */
function holdJournalScope(pi: BotHost, branch: readonly JournalEntry[], connect: boolean): void {
	const kept = latestBot(branch);
	if (kept) holdBotFolder(kept.bot.folder);
	let widened = false;
	if (!botMcpScopeTold()) {
		if (kept) widened = setBotMcpScope(kept.hostMcp ?? null, "journal").widened;
	}
	if (!connect) return;
	const session = pi.pi.AgentRegistry.global().get(pi.pi.MAIN_AGENT_ID)?.session;
	if (session) void enforceScope(session, widened).catch(() => {});
}

interface WorkContext {
	agent: { kind: string };
	sessionManager: BotHomeManager & { getBranch(): readonly JournalEntry[] };
}

const WORK_CONTEXT = "momo.work-context";
interface ContextReply {
	note: unknown;
	cursor: unknown;
}
const pending = new Map<string, (reply?: ContextReply) => void>();

function receiptScope(ctx: WorkContext, context: BotContext) {
	const approval = mainApprovalMode();
	const held = turnScope();
	const key = JSON.stringify([
		botHomeOf(ctx.sessionManager),
		botScope(context),
		botMcpScope(),
		approval,
		held?.scope,
		held?.bot,
	]);
	return { key, reusable: !!approval && !held };
}

/** At restart the spawn can already have narrower grants than the last journal entry. */
function currentBoard(context: BotContext): BotContext {
	if (!botMcpScopeTold()) return context;
	const scope = botMcpScope();
	return { ...context, hostMcp: scope && [...scope] };
}

/** The journal and the live conversation must both confirm the note. */
function received(branch: readonly JournalEntry[], receipt: BotReceipt): boolean {
	const last = branch.findLast(
		entry => entry.type === "compaction" || (entry.type === "custom_message" && entry.customType === BOT_NOTE_TYPE),
	);
	if (last?.type !== "custom_message" || record(record(last).details).memoryId !== receipt.id) return false;
	try {
		const session = boundEnv()?.session();
		return !!session && hasBotReceipt(session, receipt);
	} catch {
		// The session can detach before stock starts its next request.
		return false;
	}
}

/** Re-arm for the next request, leaving ordinary tool rounds off stock's context clone path. */
function armWorkContext(ctx: WorkContext): void {
	if (ctx.agent.kind === "main") armContextHook(WORK_CONTEXT, ctx.sessionManager)();
}

/** The core authorizes each read against the live session. Recheck identity
 * after *both* replies to avoid delivering the first across a session change. */
async function requestContext(
	ctx: WorkContext,
	context: BotContext | undefined,
	request: { work?: boolean; memory?: boolean; cursor?: object },
) {
	const env = boundEnv();
	if (ctx.agent.kind !== "main" || !env) return;
	const manager = ctx.sessionManager;
	const home = botHomeOf(manager);
	if (!home.sessionPath || !home.sessionId) return;
	const ask = async (memory: boolean) => {
		const id = randomUUID();
		const { promise, resolve } = Promise.withResolvers<ContextReply | undefined>();
		const finish = (reply?: ContextReply) => {
			pending.delete(id);
			clearTimeout(timer);
			resolve(reply);
		};
		const timer = setTimeout(finish, 1000);
		pending.set(id, finish);
		try {
			env.emit({
				type: "work_context",
				id,
				session: home.sessionPath,
				sessionId: home.sessionId,
				bot: context?.bot.id,
				...(memory && { memory: true }),
				...(memory && request.cursor && { cursor: request.cursor }),
			});
		} catch {
			// Recheck ownership below even if the bridge disconnected. The
			// journal still holds a board but no memory read was authorized.
			finish();
		}
		return { id, ...(await promise) };
	};
	try {
		const [work, memory] = await Promise.all([
			request.work ? ask(false) : undefined,
			request.memory && context ? ask(true) : undefined,
		]);
		requireBotHome(home, botHomeOf(manager));
		requireBotHome(home, botHomeOf(env.session().sessionManager));
		const current = latestBot(manager.getBranch());
		if (context ? !sameBot(current, context) : current) return;
		const live = typeof work?.note === "string" ? work.note : undefined;
		// A change must fit in full. Dropping a malformed update also drops
		// the cursor, so the next request cannot build on an unseen delta.
		const cursor = memory?.cursor;
		const note = typeof memory?.note === "string" && memory.note ? memory.note : undefined;
		if (
			!memory ||
			!cursor ||
			typeof cursor !== "object" ||
			Array.isArray(cursor) ||
			(!note && memory.note !== null) ||
			(note && Buffer.byteLength(note) > BUDGETS.memory)
		)
			return { live };
		return { live, memory: { id: memory.id, note, cursor } };
	} catch {
		// A disconnected or replaced lane supplies no context.
		return;
	}
}

/** Called once per extension instance (main and every subagent rebinding) by index.ts. */
export function install(pi: BotHost): void {
	// The opaque cursor never leaves this instance except on an authorized
	// core request. Journal only the matching receipt, never a second copy
	// of MEMORY.md. A new instance, a fork or a lost note starts fresh.
	let held: { scope: string; receipt: BotReceipt; board: BotSnapshot; cursor: object } | undefined;
	let generation = 0;
	let projection: "restore" | "prompt" | undefined = "restore";
	const reset = (_event: unknown, ctx: WorkContext) => {
		if (ctx.agent.kind !== "main") return;
		held = undefined;
		generation++;
		projection = "restore";
		armWorkContext(ctx);
	};
	for (const name of ["session_compact", "session_start", "session_switch", "session_branch", "session_tree"] as const)
		pi.on(name, reset);

	// Restore and mid-run compaction can continue without before_agent_start.
	// In that case include a snapshot in this projection only. It cannot
	// establish a cursor since stock never journals this tail.
	installContextHook(pi, WORK_CONTEXT, async (event: { messages: readonly unknown[] }, ctx: WorkContext) => {
		if (ctx.agent.kind !== "main" || !event.messages.length || !projection) return;
		// Stock may re-arm the hook at agent_start or keep it installed.
		// Consume the request before awaiting and never replay an authorized tail.
		const restoring = projection === "restore";
		projection = undefined;
		const at = generation;
		const context = latestBot(ctx.sessionManager.getBranch());
		const scope = context && receiptScope(ctx, context);
		const result = await requestContext(ctx, context, { work: true, memory: restoring });
		if (at !== generation || !result) return;
		if (context && scope?.key !== receiptScope(ctx, context).key) return;
		const restored =
			restoring && context && result.memory ? botNote(currentBoard(context), [], "", result.memory.note) : null;
		const content = [result.live, restored?.content].filter(Boolean).join("\n\n");
		if (!content) return;
		return {
			messages: [
				...event.messages,
				{
					role: "custom",
					customType: WORK_CONTEXT,
					content,
					display: false,
					timestamp: Date.now(),
					attribution: "agent",
				},
			],
		};
	});
	guardBotMcpScope(pi);
	guardBotWrites(pi);
	// A restarted bot chat keeps its owner's scope from the journal until the core says one. This module loads after
	// stock's boot `session_start` (index.ts), so the live branch is read now; a branch with no bot payload (a /new in
	// the same tab) keeps the scope this omp holds: the tab is still the bot's.
	const branch = mainBranch(pi);
	if (branch) holdJournalScope(pi, branch, true);
	for (const name of ["session_start", "session_switch"] as const) {
		pi.on(name, (_event, ctx) => {
			if (ctx.agent.kind === "main") holdJournalScope(pi, ctx.sessionManager.getBranch(), true);
		});
	}
	registerPromptSection(pi, BOT_SECTION_ID, ctx => {
		if (ctx.agent.kind !== "main") return undefined;
		const context = latestBot(ctx.sessionManager.getBranch());
		return context ? botSection(context.bot, readBotFile(context.bot.folder, SOUL_FILE)) : undefined;
	});
	pi.on("before_agent_start", async (event, ctx) => {
		if (ctx.agent.kind !== "main") return undefined;
		const branch = ctx.sessionManager.getBranch();
		// Before the turn's first tool call, whatever loaded or arrived since.
		holdJournalScope(pi, branch, false);
		const context = latestBot(branch);
		const at = ++generation;
		projection = undefined;
		// Consume the receipt before awaiting. Another queued prompt that wins
		// the generation must start fresh even if both saw the same branch.
		const prior = held;
		held = undefined;
		const scope = context && receiptScope(ctx, context);
		const previous = prior && prior.scope === scope?.key && received(branch, prior.receipt) ? prior : undefined;
		const result = context
			? await requestContext(ctx, context, { memory: true, cursor: previous?.cursor })
			: undefined;
		if (at !== generation) return;
		if (
			context &&
			(!result ||
				receiptScope(ctx, context).key !== scope?.key ||
				(previous && !received(ctx.sessionManager.getBranch(), previous.receipt)))
		) {
			projection = "restore";
			armWorkContext(ctx);
			return;
		}
		projection = "prompt";
		armWorkContext(ctx);
		const memory = result?.memory;
		// A paused bot may have a board but no permission to read memory.
		// Deliver its current board in full without establishing a receipt.
		const prompt = typeof event.prompt === "string" ? event.prompt : "";
		const note = context
			? botNote(currentBoard(context), branch, prompt, memory?.note, memory && previous?.board)
			: null;
		const clock = turnClock();
		const content = note ? `${clock}\n${note.content}` : clock;
		if (scope?.reusable && memory) {
			if (note) {
				const receipt = botReceipt(memory.id, content, previous?.receipt);
				held = { scope: scope.key, receipt, board: note.board, cursor: memory.cursor };
			} else held = previous;
		}
		return {
			message: {
				customType: note ? BOT_NOTE_TYPE : "momo.turn-clock",
				content,
				display: false,
				details: note && held ? { memoryId: held.receipt.id } : undefined,
				attribution: "agent",
			},
		};
	});
}

interface BotSession {
	isStreaming: boolean;
	sessionManager: BotHomeManager & {
		getBranch(): readonly JournalEntry[];
		appendCustomEntry(customType: string, data: unknown): unknown;
		ensureOnDisk(): Promise<void>;
		flush(): Promise<void>;
	};
}

export const methods = guard("bots", {
	"work_context.resolve": async params => {
		const { id, note, cursor } = record(params);
		const finish = typeof id === "string" ? pending.get(id) : undefined;
		finish?.({ note, cursor });
		return !!finish;
	},
	[BOT_HOME_PERSIST]: async (expected, env) => {
		const session = env.session() as unknown as BotSession;
		const manager = session.sessionManager;
		requireBotHome(expected, botHomeOf(manager));
		// Stock otherwise defers a fresh journal until the first assistant message.
		await manager.ensureOnDisk();
		requireBotHome(expected, botHomeOf(env.session().sessionManager));
		return {};
	},
	/**
	 * `BotContext` and `kickoff?` → `{changed}` and `BotChatFacts`: journaled only when it says something the newest
	 * entry does not.
	 */
	[BOT_METHOD]: async (params, env) => {
		const context = parseBotContext(params);
		if (!context) throw new Error(`${BOT_METHOD} needs a bot with an id, a name and a folder`);
		const session = env.session() as unknown as BotSession;
		const manager = session.sessionManager;
		const expected =
			params && typeof params === "object" && "expectedHome" in params ? params.expectedHome : undefined;
		if (expected !== undefined) requireBotHome(expected, botHomeOf(manager));
		holdBotFolder(context.bot.folder);
		if (context.bot.home !== undefined) setBotTitleHome(context.bot.home);
		const branch = manager.getBranch();
		const kickoff = (params as { kickoff?: unknown } | null)?.kickoff;
		const facts = chatFacts(branch, typeof kickoff === "string" ? kickoff : undefined, session.isStreaming === true);
		const changed = !sameBot(latestBot(branch), context);
		if (changed) manager.appendCustomEntry(BOT_ENTRY, context);
		// Before the answer: the core tells the owner the change took once every live chat dropped what it revoked.
		await applyScope(session, context.hostMcp ?? null);
		if (expected !== undefined) await manager.flush();
		return { changed, ...facts };
	},
});
