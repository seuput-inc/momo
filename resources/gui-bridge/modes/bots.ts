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
 * - holds the chat to the host MCP servers its owner allows (`hostMcp`, extensions/mcp-bot-scope.ts): the payload's
 *   scope (or, when this omp starts, the newest one the journal kept) drops the rest from the session before the
 *   payload is answered, and a `tool_call` guard refuses any call that reaches one of them anyway (a subagent's, an
 *   eval cell's or a tool command's call included).
 */
import { botMcpScope, setBotMcpScope } from "../extensions/mcp-bot-scope";
import { guard } from "../health";
import { type JournalEntry, type PromptSectionHost, registerPromptSection } from "../prompt-sections";
import { turnClock } from "../turn-clock";
import { readBotFile } from "./bot-files";
import {
	BOT_ENTRY,
	BOT_HOME_PERSIST,
	BOT_METHOD,
	BOT_NOTE_TYPE,
	BOT_SECTION_ID,
	type BotHomeManager,
	botHomeOf,
	MEMORY_FILE,
	requireBotHome,
	SOUL_FILE,
} from "./bots-contracts";
import { botNote, botSection, chatFacts, latestBot, parseBotContext, sameBot } from "./bots-core";

/** The slice of omp's ExtensionAPI this module uses (no omp imports, like prompt-sections.ts). */
interface BotHost extends PromptSectionHost {
	on(
		event: "before_agent_start",
		handler: (
			event: { prompt?: string; systemPrompt: string[] },
			ctx: { agent: { kind: string }; sessionManager: { getBranch(): readonly JournalEntry[] } },
		) => { message: Record<string, unknown> } | undefined,
	): void;
	on(
		event: "session_start" | "session_switch",
		handler: (
			event: unknown,
			ctx: { agent: { kind: string }; sessionManager: { getBranch(): readonly JournalEntry[] } },
		) => void,
	): void;
	on(
		event: "tool_call",
		handler: (event: { toolName: string; input?: unknown }) => Promise<{ block: true; reason: string } | undefined>,
	): void;
	pi: { AgentRegistry: { global(): { get(id: string): { session: unknown } | undefined } }; MAIN_AGENT_ID: string };
}

/**
 * Holds this omp to `hostMcp`: the scope is set before anything awaits (the `tool_call` guard refuses by it at once),
 * then the MCP module, loaded only when a scope is in play since it loads stock, makes the connections match.
 */
async function applyScope(session: unknown, hostMcp: readonly string[] | null): Promise<void> {
	if (hostMcp === null && botMcpScope() === null) return;
	const { widened } = setBotMcpScope(hostMcp);
	const { applyBotMcpScope } = await import("../extensions/mcp");
	await applyBotMcpScope(session as Parameters<typeof applyBotMcpScope>[0], widened);
}

/** Called once per extension instance (main and every subagent rebinding) by index.ts. */
export function install(pi: BotHost): void {
	// A restarted bot chat keeps its owner's scope from the journal until main hands it the current one. A branch with
	// no bot payload (a /new in the same tab) keeps the scope this omp holds: the tab is still the bot's.
	for (const name of ["session_start", "session_switch"] as const) {
		pi.on(name, (_event, ctx) => {
			if (ctx.agent.kind !== "main") return;
			const kept = latestBot(ctx.sessionManager.getBranch());
			if (!kept) return;
			const session = pi.pi.AgentRegistry.global().get(pi.pi.MAIN_AGENT_ID)?.session;
			if (session) void applyScope(session, kept.hostMcp ?? null).catch(() => {});
		});
	}
	pi.on("tool_call", async event => {
		if (botMcpScope() === null) return undefined;
		const { scopedToolRefusal } = await import("../extensions/mcp");
		const reason = await scopedToolRefusal(event.toolName, event.input);
		return reason ? { block: true, reason } : undefined;
	});
	registerPromptSection(pi, BOT_SECTION_ID, ctx => {
		if (ctx.agent.kind !== "main") return undefined;
		const context = latestBot(ctx.sessionManager.getBranch());
		return context ? botSection(context.bot, readBotFile(context.bot.folder, SOUL_FILE)) : undefined;
	});
	pi.on("before_agent_start", (event, ctx) => {
		if (ctx.agent.kind !== "main") return undefined;
		const branch = ctx.sessionManager.getBranch();
		const context = latestBot(branch);
		const note = context
			? botNote(
					context,
					branch,
					typeof event.prompt === "string" ? event.prompt : "",
					readBotFile(context.bot.folder, MEMORY_FILE),
				)
			: null;
		const clock = turnClock();
		return {
			message: {
				customType: note ? BOT_NOTE_TYPE : "momo.turn-clock",
				content: note ? `${clock}\n${note.content}` : clock,
				display: false,
				details: note
					? { digest: note.digest, ...(note.memory === undefined ? {} : { memory: note.memory }) }
					: undefined,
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
