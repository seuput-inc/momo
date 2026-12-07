/**
 * What main hands a bot's chat (modes/bots.ts) and what the chat keeps of it. Dependency-free: main imports it to
 * build the payload, the bridge to read it.
 */
import SECTION from "./bot-section.json" with { type: "json" };

/** The bridge method main calls (through the local command `agent_control_bot`) whenever the payload changed. */
export const BOT_METHOD = "agent_control.bot";
/** Host-private: the running session manager's identity, never a device's tab or file claim. */
export const BOT_HOME_OBSERVATION = "agent_control.bot_home_observation";
export const BOT_HOME_PERSIST = "agent_control.bot_home_persist";

export interface BotHomeIdentity {
	cwd: string;
	sessionId: string;
	sessionPath: string | undefined;
}

export interface BotHomeManager {
	getCwd(): string;
	getSessionId(): string;
	getSessionFile(): string | undefined;
}

export function botHomeOf(manager: BotHomeManager): BotHomeIdentity {
	return { cwd: manager.getCwd(), sessionId: manager.getSessionId(), sessionPath: manager.getSessionFile() };
}

/** A session switch between observation and a write must leave the new chat alone. */
export function requireBotHome(
	expected: unknown,
	current: BotHomeIdentity,
): asserts expected is BotHomeIdentity & Record<string, unknown> {
	if (
		!current.sessionPath ||
		typeof expected !== "object" ||
		expected === null ||
		!("sessionPath" in expected) ||
		expected.sessionPath !== current.sessionPath ||
		!("sessionId" in expected) ||
		expected.sessionId !== current.sessionId ||
		!("cwd" in expected) ||
		expected.cwd !== current.cwd
	)
		throw new Error("The bot's home chat changed before delivery.");
}

/** The journal entry holding the newest payload, read back after a restart. */
export const BOT_ENTRY = "momo.bot";
/** The custom message that tells the bot what changed in its items and its other chats since it last heard. */
export const BOT_NOTE_TYPE = "momo.bot-note";
export const BOT_SECTION_ID = "momo-bot";
/** Who the bot is, written by the bot itself in its folder on its first run. */
export const SOUL_FILE = "SOUL.md";
/** What the bot keeps as facts, one per line; its first lines come with its turns (`botNote`). */
export const MEMORY_FILE = "MEMORY.md";
/** The most of `SOUL.md` the section carries (UTF-16 units; the core's renderer reads the same number). */
export const SOUL_MAX: number = SECTION.soulMax;
/** Every this many turns the owner typed, the note reminds the bot to put open questions on items (Orca's every 5th). */
export const OWNER_REMINDER_EVERY = 5;

export interface BotItemBrief {
	number: number;
	title: string;
	status: string;
	question?: { text: string; options: string[]; recommended?: number };
}

export interface BotContext {
	/** `firstRun`: the home chat of a bot in its first run (the core's `bot_first_run.rs`), which carries its rules. */
	bot: { id: string; name: string; paused: boolean; folder: string; home?: string | null; firstRun: boolean };
	/** Open, unsnoozed items of this bot. */
	items: BotItemBrief[];
	/** Items waiting on the owner's answer. */
	needsYou: BotItemBrief[];
	/** Titles of this bot's other chats that are working now. */
	live: string[];
	/**
	 * The host's worker budget, memory and heavy slots shared by every bot (the core's `sessions::queue::host_line`):
	 * `active workers X/Y (all bots) · RAM normal (free/total GB free) · heavy slots A/B`.
	 */
	host?: string;
	/**
	 * The host MCP servers its chats may use (the core's `BotRecord.host_mcp`): null or absent = every one, a list = only
	 * those (`extensions/mcp-bot-scope.ts`). The owner sets it; an agent never does.
	 */
	hostMcp?: string[] | null;
}

/**
 * What `agent_control.bot` answers besides `changed`: what the chat's branch says, read by the core's first run. Asked
 * with `kickoff` (the newest kickoff's mail id): `none` while the journal does not hold it, `queued` with no answer
 * after it yet, `silent` answered without a word, `spoke`.
 */
export interface BotChatFacts {
	ownerTurns: number;
	streaming: boolean;
	kickoff: "none" | "queued" | "silent" | "spoke";
	/** What started the last answered turn: the owner's words (`owner`), or who else wrote (`from`). */
	lastTurn?: { owner: boolean; text: string; from?: string; wroteMemory?: true };
}
