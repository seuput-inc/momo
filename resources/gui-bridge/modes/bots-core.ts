/**
 * The rules of a bot's chat (modes/bots.ts): what main's payload may hold, the prompt section that tells the agent it
 * is a bot, and the per-turn note of what changed (after Orca's bot preamble and turn context notes, re-implemented).
 * No omp imports: the GUI's vitest loads it directly.
 */
import { AGENT_MESSAGE_START, MAIL_CUSTOM_TYPE } from "../agent-control-contracts";
import { parseHostMcp, scopeLine } from "../extensions/mcp-bot-scope";
import SECTION from "./bot-section.json" with { type: "json" };
import {
	BOT_ENTRY,
	type BotChatFacts,
	type BotContext,
	type BotItemBrief,
	OWNER_REMINDER_EVERY,
	SOUL_MAX,
} from "./bots-contracts";
import BUDGETS from "./context-compiler.json" with { type: "json" };

const TEXT_MAX = 400;
const LIST_MAX = 50;
const encoder = new TextEncoder();
const decoder = new TextDecoder("utf-8", { ignoreBOM: true });
const markerBytes = encoder.encode(BUDGETS.truncated).length;

// The same UTF-8 budgets as the native context compiler. Keep every
// section independent, including the space for its truncation marker.
function bounded(text: string, budget: number): string {
	const bytes = encoder.encode(text);
	if (bytes.length <= budget) return text;
	if (budget < markerBytes) return "";
	let end = budget - markerBytes;
	while (((bytes[end] ?? 0) & 0xc0) === 0x80) end--;
	return decoder.decode(bytes.subarray(0, end)) + BUDGETS.truncated;
}

function sliceUnits(text: string, limit: number): string {
	const last = text.charCodeAt(limit - 1);
	return text.slice(0, last >= 0xd800 && last <= 0xdbff ? limit - 1 : limit);
}

type TurnContext = BotContext & { activeGoals?: string[]; recentEvents?: string[] };

function lines(value: unknown): string[] {
	return Array.isArray(value) ? value.map(line).filter(Boolean).slice(0, LIST_MAX) : [];
}

function field(value: unknown, name: string): unknown {
	return typeof value === "object" && value !== null ? (value as Record<string, unknown>)[name] : undefined;
}

function line(value: unknown): string {
	return typeof value === "string" ? sliceUnits(value.replace(/\s+/g, " ").trim(), TEXT_MAX) : "";
}

type PlannedState = { snoozed?: true; blockedBy?: number; queued?: true; assigned?: true; ready?: true };

// Keep the board's decision in the journal. Older entries lack assignment and dependency information.
function plannedState(value: unknown): PlannedState {
	const state: PlannedState = {};
	for (const key of ["snoozed", "queued", "assigned", "ready"] as const) {
		if (field(value, key) === true) state[key] = true;
	}
	const blockedBy = field(value, "blockedBy");
	if (typeof blockedBy === "number" && Number.isSafeInteger(blockedBy) && blockedBy > 0) state.blockedBy = blockedBy;
	return state;
}

function brief(value: unknown): BotItemBrief | null {
	const number = field(value, "number");
	const title = line(field(value, "title"));
	const status = line(field(value, "status"));
	if (typeof number !== "number" || !Number.isSafeInteger(number) || !title || !status) return null;
	const out: BotItemBrief = { number, title, status, ...(status === "planned" ? plannedState(value) : {}) };
	if ((status === "working" || status === "waiting") && field(value, "needsCheck") === true) out.needsCheck = true;
	const question = field(value, "question");
	// Several questions asked at once: each with its quick replies, after the words around them.
	const decisions = field(question, "decisions");
	const asked = Array.isArray(decisions)
		? decisions
				.map(decision => {
					const prompt = line(field(decision, "question"));
					const replies = field(decision, "options");
					const said = Array.isArray(replies) ? replies.map(line).filter(Boolean).slice(0, 10) : [];
					return prompt && said.length ? `${prompt} (${said.join(" / ")})` : prompt;
				})
				.filter(Boolean)
				.slice(0, 5)
		: [];
	const text = [line(field(question, "text")), ...asked].filter(Boolean).join("; ");
	if (text) {
		const options = field(question, "options");
		const recommended = field(question, "recommended");
		out.question = {
			text,
			options: Array.isArray(options) ? options.map(line).filter(Boolean).slice(0, 10) : [],
			...(typeof recommended === "number" && Number.isSafeInteger(recommended) ? { recommended } : {}),
		};
	}
	return out;
}

function briefs(value: unknown): BotItemBrief[] {
	return Array.isArray(value)
		? value
				.map(brief)
				.filter((item): item is BotItemBrief => item !== null)
				.slice(0, LIST_MAX)
		: [];
}

/** Main's payload, checked at the trust boundary; null when it names no bot. */
export function parseBotContext(params: unknown): TurnContext | null {
	const bot = field(params, "bot");
	const id = line(field(bot, "id"));
	const name = line(field(bot, "name"));
	const folder = typeof field(bot, "folder") === "string" ? (field(bot, "folder") as string) : "";
	if (!id || !name || !folder) return null;
	const activeGoals = lines(field(params, "activeGoals"));
	const recentEvents = lines(field(params, "recentEvents"));
	const home = field(bot, "home");
	const host = line(field(params, "host"));
	return {
		bot: {
			id,
			name,
			folder,
			...(typeof home === "string" || home === null ? { home } : {}),
			paused: field(bot, "paused") === true,
			firstRun: field(bot, "firstRun") === true,
		},
		items: briefs(field(params, "items")),
		needsYou: briefs(field(params, "needsYou")),
		live: lines(field(params, "live")),
		...(activeGoals.length ? { activeGoals } : {}),
		...(recentEvents.length ? { recentEvents } : {}),
		...(host ? { host } : {}),
		hostMcp: parseHostMcp(field(params, "hostMcp")),
	};
}

/** The newest payload this branch keeps (`momo.bot` entries, oldest first). */
export function latestBot(branch: readonly unknown[]): BotContext | undefined {
	for (let index = branch.length - 1; index >= 0; index--) {
		const entry = branch[index];
		if (field(entry, "type") === "custom" && field(entry, "customType") === BOT_ENTRY) {
			return parseBotContext(field(entry, "data")) ?? undefined;
		}
	}
	return undefined;
}

/** Whether `next` says something the kept payload does not (the journal gets an entry only then). */
export function sameBot(kept: BotContext | undefined, next: BotContext): boolean {
	return kept !== undefined && JSON.stringify(kept) === JSON.stringify(next);
}

/** Fills `{name}`-style holes in one pass, so a value that holds one is never filled again. */
export function fillSection(text: string, values: Readonly<Record<string, string>>): string {
	return text.replace(/\{(\w+)\}/g, (hole, key: string) => values[key] ?? hole);
}

/**
 * The prompt section: who the bot is and how it works. It reads only the name, the folder, its first run and
 * `SOUL.md`, so it stays the same text turn after turn and the prompt cache holds; what changes every turn goes in the
 * note. The kickoff gets a greeting and one question. On the owner's first project task the bot registers an item,
 * opens its worker and writes SOUL.md. These first-run rules last while the core says `firstRun`, even when a bot
 * created with a purpose already has SOUL.md. The words are
 * `bot-section.json`, which the core also renders for a bot chat on another backend (`sidecar/bot_rules.rs`).
 */
export function botSection(bot: BotContext["bot"], soul: string | null): string {
	const who = soul?.trim() ? fillSection(SECTION.soul, { soul: sliceUnits(soul.trim(), SOUL_MAX) }) : SECTION.noSoul;
	return [
		"<momo-bot>",
		SECTION.tools,
		SECTION.extensions,
		SECTION.tempCleanup,
		SECTION.worktreeCleanup,
		...SECTION.rules,
		"",
		fillSection(SECTION.intro, { name: bot.name, folder: bot.folder }),
		bot.firstRun ? `${who}\n${SECTION.firstRun.join("\n")}` : who,
		"</momo-bot>",
	].join("\n");
}

const READY = "planned · ready";

function itemStatus(entry: BotItemBrief & PlannedState): string {
	if (entry.status !== "planned") return entry.status;
	if (entry.snoozed) return "planned · snoozed";
	if (entry.blockedBy) return `planned · after #${entry.blockedBy}`;
	if (entry.queued) return "planned · queued";
	return entry.ready && !entry.assigned ? READY : "planned";
}

// Only use typed item numbers. Titles and questions can contain arbitrary "#N" text.
function checkHint(entries: BotItemBrief[], status: string, template: string): string {
	const flagged = entries.filter(row => row.status === status && row.needsCheck);
	if (!flagged.length) return "";
	const ids = flagged
		.slice(0, 3)
		.map(row => `#${row.number}`)
		.join(", ");
	const items = flagged.length > 3 ? `${ids} (+${flagged.length - 3})` : ids;
	return fillSection(template, { items });
}

function itemList(entries: BotItemBrief[], label: string, budget: number, suggest = false) {
	let ready = 0;
	const rows = entries.map(entry => {
		const ask = entry.question
			? ` — asks: ${entry.question.text}${entry.question.options.length ? ` (${entry.question.options.join(" / ")})` : ""}`
			: "";
		const status = itemStatus(entry);
		if (entry.status === "planned" && status === READY) ready++;
		const { number, title } = entry;
		return { number, title, status, ask, text: `- #${number} ${title} [${status}]${ask}` };
	});
	const batch = suggest && ready >= 2;
	const checks = suggest
		? [checkHint(entries, "working", SECTION.idleHint), checkHint(entries, "waiting", SECTION.waitHint)]
				.filter(Boolean)
				.join(" ")
		: undefined;
	const hint = [batch && SECTION.readyHint, checks].filter(Boolean).join(" ");
	const body = rows.length ? `${label}:\n${rows.map(row => row.text).join("\n")}` : "";
	const kept = bounded(body, budget - (hint ? encoder.encode(hint).length + 1 : 0));
	// Keep the bounded text and typed numbers, never the hidden question
	// bodies beyond the budget. A cut list cannot serve as a row diff.
	return {
		numbers: rows.map(row => row.number),
		rows: kept === body ? rows : undefined,
		text: hint ? `${kept}\n${hint}` : kept,
		batch,
		checks,
	};
}

function digestSections(context: TurnContext) {
	const waiting = new Set(context.needsYou.map(row => row.number));
	const open = context.items.filter(row => row.status !== "needs_you" || !waiting.has(row.number));
	return {
		scope: botScope(context),
		servers: scopeLine(context.hostMcp),
		paused: context.bot.paused ? "You are paused: nothing wakes you until the owner resumes you." : "",
		open: itemList(open, "Open items", BUDGETS.items, !context.bot.paused),
		owner: itemList(context.needsYou, "Waiting on the owner", BUDGETS.needsYou),
		live: context.live.length
			? bounded(`Your other chats at work now: ${context.live.join("; ")}.`, BUDGETS.live)
			: "",
		host: context.host ? bounded(`Host: ${context.host}.`, BUDGETS.host) : "",
		goals: context.activeGoals?.length
			? bounded(`Active goals:\n${context.activeGoals.join("\n")}`, BUDGETS.activeGoals)
			: "",
		events: context.recentEvents?.length
			? bounded(`Recent events:\n${context.recentEvents.join("\n")}`, BUDGETS.recentEvents)
			: "",
	};
}

/** Keep changes keyed by number within each list. A move to the other list is
 * an update there. A reorder of surviving rows needs a fresh snapshot. */
function listChanges(
	before: ReturnType<typeof itemList>,
	next: ReturnType<typeof itemList>,
	label: string,
	budget: number,
) {
	if (!before.rows || !next.rows) return;
	if (before.text === next.text) return "";
	const old = new Map(before.rows.map((row, index) => [row.number, { ...row, index }]));
	let last = -1;
	const changed: string[] = [];
	for (const row of next.rows) {
		const prior = old.get(row.number);
		if (prior) {
			if (last >= prior.index) return;
			last = prior.index;
		}
		if (row.text === prior?.text) continue;
		changed.push(
			prior && row.title === prior.title && !row.ask && !prior.ask ? `- #${row.number} [${row.status}]` : row.text,
		);
	}
	const checks = next.checks === before.checks ? "" : (next.checks ?? "");
	const cleared = before.checks && next.checks === "" && next.rows.length;
	const hint = [
		next.batch && (changed.length || !before.batch) && SECTION.readyHint,
		cleared ? SECTION.checksCleared : checks,
	]
		.filter(Boolean)
		.join(" ");
	const text = [changed.length && `${label}:\n${changed.join("\n")}`, hint].filter(Boolean).join("\n");
	return encoder.encode(text).length <= budget ? text : undefined;
}

const NO_ITEMS = "No open items.";
export type BotSnapshot = ReturnType<typeof digestSections>;

export function botScope({ bot, hostMcp }: TurnContext): string {
	return JSON.stringify([bot.id, bot.name, bot.folder, bot.home, bot.firstRun, hostMcp]);
}

/** Same full note and per-section updates as the native sidecar (`bot_rules.rs`).
 * Only a received note in the same live conversation can supply `previous`. */
export function botDigest(context: TurnContext, previous?: TurnContext): string {
	return digestText(digestSections(context), previous && digestSections(previous));
}

function digestText(now: BotSnapshot, before?: BotSnapshot): string {
	const empty = !now.open.text && !now.owner.text;
	const full = (removed = "") =>
		[
			now.paused,
			empty ? NO_ITEMS : now.open.text,
			now.owner.text,
			now.live,
			now.host,
			now.servers,
			now.goals,
			now.events,
			removed,
		]
			.filter(Boolean)
			.join("\n\n");
	if (!before || before.scope !== now.scope) return full();
	const ids = (parts: BotSnapshot) => [...parts.open.numbers, ...parts.owner.numbers];
	const prior = ids(before);
	const current = ids(now);
	const seen = new Set(prior);
	const kept = new Set(current);
	const gone = [...seen].filter(number => !kept.has(number));
	const removed = gone.length ? `Removed from list: ${gone.map(n => `#${n}`).join(", ")}.` : "";
	const changed = before.open.text !== now.open.text || before.owner.text !== now.owner.text;
	if (changed && (seen.size !== prior.length || kept.size !== current.length)) return full(removed);
	const open = changed ? listChanges(before.open, now.open, "Open item updates", BUDGETS.items) : "";
	const owner = changed
		? listChanges(before.owner, now.owner, "Waiting on the owner (updates)", BUDGETS.needsYou)
		: "";
	if (open === undefined || owner === undefined) return full(removed);
	const change = (key: "paused" | "live" | "host" | "goals" | "events", cleared: string) =>
		now[key] === before[key] ? "" : now[key] || cleared;
	return [
		change("paused", "Resumed."),
		open,
		owner,
		removed,
		empty && prior.length ? NO_ITEMS : "",
		change("live", "No other chats at work."),
		change("host", "Host status unavailable."),
		change("goals", "No active goals."),
		change("events", "No recent events."),
	]
		.filter(Boolean)
		.join("\n\n");
}

function text(content: unknown): string {
	if (typeof content === "string") return content;
	if (!Array.isArray(content)) return "";
	return content.map(part => (field(part, "type") === "text" ? String(field(part, "text") ?? "") : "")).join("");
}

/** A prompt the owner typed, as opposed to another session's message, a mail or a wake-up. */
export function ownerPrompt(prompt: string): boolean {
	return (
		prompt.trim().length > 0 &&
		!AGENT_MESSAGE_START.test(prompt) &&
		!prompt.trimStart().startsWith("<momo-") &&
		!/\[momo (?:dispatch|request) /.test(prompt)
	);
}

/** How many turns the owner typed on this branch before this one. */
function ownerTurns(branch: readonly unknown[]): number {
	let count = 0;
	for (const entry of branch) {
		const message = field(entry, "message");
		if (field(entry, "type") === "message" && field(message, "role") === "user") {
			if (ownerPrompt(text(field(message, "content")))) count++;
		}
	}
	return count;
}

/** The most of the owner's words `lastTurn` carries. */
const TURN_TEXT_MAX = 8000;
const AGENT_FROM = /^\s*<momo-agent-message[^>]*?\sfrom="([^"]*)"/;
/** A pasted block, or one left open, which runs to the end (the core's `typed_words` cuts the same). */
const PASTED = /<pasted_content\b[\s\S]*?(?:<\/pasted_content\b[^>]*>|$)/g;
const CUT = "\u2063";

/**
 * An owner message's own typed words (Orca's `ownerTypedSegments`): its physical lines with quoted lines (`>`) and
 * pasted blocks left out, so a pasted old chat never reads as the owner asking. The core's lane reads a chat on
 * another backend the same way (`sidecar/bot_rules.rs` `typed_words`).
 */
export function typedWords(text: string): string {
	return text
		.replace(PASTED, CUT)
		.split(/\r?\n/)
		.filter(line => !line.trimStart().startsWith(">"))
		.flatMap(line => line.split(CUT))
		.map(segment => segment.replace(/\s+/g, " ").trim())
		.filter(segment => segment !== "")
		.join("\n");
}

/**
 * What started the last answered turn on the branch (the core's memory journal names where a memory line came from,
 * and keeps a line a tidy-up moved out unless the owner's own words in that turn ask for it): the owner's words, or
 * who else wrote (another session's message, a report).
 */
export function lastTurn(branch: readonly unknown[]): BotChatFacts["lastTurn"] {
	let starter: BotChatFacts["lastTurn"];
	let answered: BotChatFacts["lastTurn"];
	// Whether the turn under way changed MEMORY.md: a tool that can write ran on it and succeeded. The core takes a line
	// out of MEMORY.md again only when the chat wrote the file for sure, never on an edit nothing says is the chat's (a
	// read of the file while the owner restores a line in an editor is not a write).
	let wrote = false;
	let writing = new Set<string>();
	for (const entry of branch) {
		const type = field(entry, "type");
		if (type === "custom_message" && field(entry, "customType") === MAIL_CUSTOM_TYPE) {
			const details = field(entry, "details");
			const from = field(details, "fromTitle") ?? field(details, "from");
			starter = { owner: false, text: "", from: typeof from === "string" && from ? from : "a report" };
			wrote = false;
			writing = new Set();
			continue;
		}
		if (type !== "message") continue;
		const message = field(entry, "message");
		const role = field(message, "role");
		if (role === "user") {
			const said = text(field(message, "content"));
			starter = ownerPrompt(said)
				? { owner: true, text: typedWords(said).slice(0, TURN_TEXT_MAX) }
				: { owner: false, text: "", from: AGENT_FROM.exec(said)?.[1] || "Momo" };
			wrote = false;
			writing = new Set();
		} else if (role === "assistant" && starter) {
			for (const id of memoryWrites(field(message, "content"))) writing.add(id);
			answered = wrote ? { ...starter, wroteMemory: true } : starter;
		} else if (role === "toolResult" && starter) {
			const id = field(message, "toolCallId");
			if (typeof id === "string" && writing.has(id) && field(message, "isError") !== true) wrote = true;
			if (wrote && answered) answered = { ...answered, wroteMemory: true };
		}
	}
	return answered;
}

/** Tools that only read: one of them naming MEMORY.md never changed it. */
const READ_ONLY_TOOLS = new Set(["read", "grep", "glob", "find", "ls", "lsp", "ast_grep", "web_search", "fetch"]);

/** The ids of an assistant message's calls of a tool that can write, with MEMORY.md in their arguments. */
function memoryWrites(content: unknown): string[] {
	if (!Array.isArray(content)) return [];
	return content.flatMap(block => {
		const id = field(block, "id");
		const name = field(block, "name");
		return field(block, "type") === "toolCall" &&
			typeof id === "string" &&
			!(typeof name === "string" && READ_ONLY_TOOLS.has(name)) &&
			JSON.stringify(field(block, "arguments") ?? "").includes("MEMORY.md")
			? [id]
			: [];
	});
}

/** What the branch says for the core's first run (`BotChatFacts`); `kickoff` names the newest kickoff's mail id. */
export function chatFacts(branch: readonly unknown[], kickoff: string | undefined, streaming: boolean): BotChatFacts {
	let state: BotChatFacts["kickoff"] = "none";
	for (const entry of branch) {
		if (
			kickoff &&
			field(entry, "type") === "custom_message" &&
			field(entry, "customType") === MAIL_CUSTOM_TYPE &&
			field(field(entry, "details"), "id") === kickoff
		)
			state = "queued";
		const message = field(entry, "message");
		// An answer with no words (one that only called tools, or failed) is silent.
		if (state !== "none" && field(entry, "type") === "message" && field(message, "role") === "assistant")
			state = state === "spoke" || text(field(message, "content")).trim() ? "spoke" : "silent";
	}
	const turn = lastTurn(branch);
	return { ownerTurns: ownerTurns(branch), streaming, kickoff: state, ...(turn ? { lastTurn: turn } : {}) };
}

export const OWNER_REMINDER = "Put any question still waiting for the owner on an item (momo_item set with ask).";

/** The native compiler supplies an already masked, quoted and bounded snapshot
 * or delta. Do not cut its fences or copy its contents into journal metadata. */
export function botNote(
	context: TurnContext,
	branch: readonly unknown[],
	prompt: string,
	memory?: string,
	previous?: BotSnapshot,
): { content: string; digest: string; board: BotSnapshot } | null {
	const board = digestSections(context);
	const digest = digestText(board, previous);
	const remind = ownerPrompt(prompt) && (ownerTurns(branch) + 1) % OWNER_REMINDER_EVERY === 0;
	if (!digest && !remind && !memory) return null;
	const content = [digest, memory, remind ? OWNER_REMINDER : ""].filter(Boolean).join("\n\n");
	return { content: `<momo-bot-note>\n${content}\n</momo-bot-note>`, digest, board };
}
