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
	BOT_NOTE_TYPE,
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

function itemList(entries: BotItemBrief[], label: string, budget: number, suggestBatch = false): string {
	let ready = 0;
	const lines = entries.map(entry => {
		const ask = entry.question
			? ` — asks: ${entry.question.text}${entry.question.options.length ? ` (${entry.question.options.join(" / ")})` : ""}`
			: "";
		const status = itemStatus(entry);
		if (entry.status === "planned" && status === READY) ready++;
		return `- #${entry.number} ${entry.title} [${status}]${ask}`;
	});
	const hint = suggestBatch && ready >= 2 ? `\n${SECTION.readyHint}` : "";
	return bounded(`${label}:\n${lines.join("\n")}`, budget - encoder.encode(hint).length) + hint;
}

/**
 * What the bot should know at this turn's start: its open items, what waits on the owner, its other chats at work and
 * the host's worker budget. The core renders the same digest for a bot chat on another backend (`bot_rules.rs`).
 */
export function botDigest(context: TurnContext): string {
	const parts = [
		context.bot.paused ? "You are paused: nothing wakes you until the owner resumes you." : "",
		context.items.length
			? itemList(context.items, "Open items", BUDGETS.items, !context.bot.paused)
			: "No open items.",
		context.needsYou.length ? itemList(context.needsYou, "Waiting on the owner", BUDGETS.needsYou) : "",
		context.live.length ? bounded(`Your other chats at work now: ${context.live.join("; ")}.`, BUDGETS.live) : "",
		context.host ? bounded(`Host: ${context.host}.`, BUDGETS.host) : "",
		scopeLine(context.hostMcp),
		context.activeGoals?.length
			? bounded(`Active goals:\n${context.activeGoals.join("\n")}`, BUDGETS.activeGoals)
			: "",
		context.recentEvents?.length
			? bounded(`Recent events:\n${context.recentEvents.join("\n")}`, BUDGETS.recentEvents)
			: "",
	];
	return parts.filter(Boolean).join("\n\n");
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

/** The newest note's details this branch holds since its last compaction (the model no longer sees older ones). */
function latestNote(branch: readonly unknown[]): { digest?: string; memory?: string } {
	let note: { digest?: string; memory?: string } = {};
	for (const entry of branch) {
		const type = field(entry, "type");
		if (type === "compaction") note = {};
		else if (type === "custom_message" && field(entry, "customType") === BOT_NOTE_TYPE) {
			const details = field(entry, "details");
			const digest = field(details, "digest");
			const memory = field(details, "memory");
			note = {
				...(typeof digest === "string" ? { digest } : {}),
				...(typeof memory === "string"
					? { memory }
					: typeof note.memory === "string"
						? { memory: note.memory }
						: {}),
			};
		}
	}
	return note;
}

/** Text between markers it cannot close: one `<`/`>` longer than its longest run of `>` (Orca's `fenceQuotedText`). */
export function fenceQuoted(text: string): string {
	let longest = 0;
	let run = 0;
	for (const char of text) {
		run = char === ">" ? run + 1 : 0;
		longest = Math.max(longest, run);
	}
	const length = Math.max(3, longest + 1);
	return ["<".repeat(length), text, ">".repeat(length)].join("\n");
}

/** MEMORY.md as a chat loads it: its first `memoryCap` lines, and how many more stay on disk (Orca's index cap). */
export function loadedMemory(memory: string | null): string {
	const lines = (memory ?? "").trimEnd().split(/\r?\n/);
	if (lines.length === 1 && lines[0] === "") return "";
	const omitted = lines.length - SECTION.memoryCap;
	const loaded =
		omitted > 0
			? [...lines.slice(0, SECTION.memoryCap), fillSection(SECTION.memoryMore, { count: String(omitted) })].join(
					"\n",
				)
			: lines.join("\n");
	// Account for both labels, separators and fences before quoting. A long
	// run of '>' expands both fences. Never slice a rendered fence or delta.
	const room = BUDGETS.memory - encoder.encode(SECTION.memoryChanged + SECTION.memoryLabel).length - 5;
	const bytes = encoder.encode(loaded);
	let fence = 3;
	let run = 0;
	let kept = 0;
	for (const [at, byte] of bytes.entries()) {
		run = byte === 62 ? run + 1 : 0;
		fence = Math.max(fence, run + 1);
		const used = at + 1 + 2 * fence;
		if (used > room) {
			while (((bytes[kept] ?? 0) & 0xc0) === 0x80) kept--;
			return decoder.decode(bytes.subarray(0, kept)) + BUDGETS.truncated;
		}
		if (used + markerBytes <= room) kept = at + 1;
	}
	return loaded;
}

/** The loaded MEMORY.md under Momo's label, fenced (Orca's `quotedBotMemory`). */
export function quotedMemory(loaded: string): string {
	return `${SECTION.memoryLabel}\n${fenceQuoted(loaded || "(empty)")}`;
}

const listLine = (line: string): boolean => /^\s*[-*+]\s+\S/.test(line);
const headingLine = (line: string): boolean => /^ {0,3}#{1,6}(?:\s|$)/.test(line);

/**
 * The lines of `lines` the other text does not hold (each as often as it holds them more), by index: the first
 * occurrences are the shared ones.
 */
function unmatched(lines: readonly string[], other: readonly string[]): number[] {
	const left = new Map<string, number>();
	for (const line of other) left.set(line, (left.get(line) ?? 0) + 1);
	const out: number[] = [];
	lines.forEach((line, index) => {
		const count = left.get(line) ?? 0;
		if (count > 0) left.set(line, count - 1);
		else out.push(index);
	});
	return out;
}

/**
 * The changed lines `at` of `lines`, each group under the heading it sits beneath in that text (re-review W2-B4: a
 * line edited and moved under another heading reads as such), or bare when the text has no heading.
 */
function underHeadings(lines: readonly string[], at: readonly number[]): string[] {
	if (!lines.some(headingLine)) return at.map(index => lines[index] ?? "");
	const out: string[] = [];
	let shown: number | undefined;
	for (const index of at) {
		let heading = -1;
		for (let above = index - 1; above >= 0; above--) {
			if (headingLine(lines[above] ?? "")) {
				heading = above;
				break;
			}
		}
		if (heading !== shown) {
			out.push(heading < 0 ? SECTION.memoryNoHeading : (lines[heading] ?? ""));
			shown = heading;
		}
		out.push(lines[index] ?? "");
	}
	return out;
}

/**
 * What the bot is told of MEMORY.md this turn (Orca's `botMemoryUpdateText`): the whole loaded file first (a fresh
 * branch, after a compaction), then only when it changed since the branch last told it: its added and removed list
 * lines when only those changed, they are fewer than the file's and the lines both hold keep their order, else the file
 * again (a moved line is in neither list). In a file with headings each added line comes under the heading it now sits
 * beneath and each removed one under the heading it sat beneath, so a line edited while it moved says where it went.
 * Null when nothing changed.
 */
export function memoryUpdate(held: string | undefined, loaded: string): string | null {
	if (held === loaded) return null;
	if (held === undefined) return quotedMemory(loaded);
	const before = held.split("\n");
	const after = loaded.split("\n");
	const addedAt = unmatched(after, before);
	const removedAt = unmatched(before, after);
	const added = addedAt.map(index => after[index] ?? "");
	const removed = removedAt.map(index => before[index] ?? "");
	const facts = [...added, ...removed].every(line => listLine(line) || line.trim() === "");
	// The lines both texts hold must stay in their order: a line moved (to another heading, or within a list) is in
	// neither list, so only the file again says where it went.
	if (!facts || added.length + removed.length > after.length || !sameOrder(before, after))
		return `${SECTION.memoryChanged}\n\n${quotedMemory(loaded)}`;
	const headed = before.some(headingLine) || after.some(headingLine);
	const block = (label: string, lines: string[]) => (lines.length ? [`${label}:`, fenceQuoted(lines.join("\n"))] : []);
	const delta = [
		headed ? `${SECTION.memoryChange} ${SECTION.memoryUnderHeading}` : SECTION.memoryChange,
		...block("Added", underHeadings(after, addedAt)),
		...block("Removed", underHeadings(before, removedAt)),
	].join("\n");
	return encoder.encode(delta).length <= BUDGETS.memory
		? delta
		: `${SECTION.memoryChanged}\n\n${quotedMemory(loaded)}`;
}

/** Whether the lines `before` and `after` share (each as often as both hold it) come in the same order in both. */
function sameOrder(before: readonly string[], after: readonly string[]): boolean {
	const count = (lines: readonly string[]) => {
		const counts = new Map<string, number>();
		for (const line of lines) counts.set(line, (counts.get(line) ?? 0) + 1);
		return counts;
	};
	const had = count(before);
	const has = count(after);
	const shared = (lines: readonly string[]) => {
		const left = new Map<string, number>();
		return lines.filter(line => {
			const taken = left.get(line) ?? 0;
			left.set(line, taken + 1);
			return taken < Math.min(had.get(line) ?? 0, has.get(line) ?? 0);
		});
	};
	const kept = shared(before);
	return shared(after).every((line, index) => line === kept[index]);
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

/**
 * The note this turn starts with, or null: the digest when it differs from the newest one the model holds, MEMORY.md
 * (`memory`, the file now; undefined when not read) when the branch does not hold this text of it (Orca's memory in
 * the launch preamble, then its turn update), and on every `OWNER_REMINDER_EVERY`th turn the owner typed the reminder
 * to put open questions on items. `memory` in the details is the loaded text the branch now holds.
 */
export function botNote(
	context: TurnContext,
	branch: readonly unknown[],
	prompt: string,
	memory?: string | null,
): { content: string; digest: string; memory?: string } | null {
	const digest = botDigest(context);
	const held = latestNote(branch);
	const changed = digest !== held.digest;
	const loaded = memory === undefined ? undefined : loadedMemory(memory);
	const told = loaded === undefined ? null : memoryUpdate(held.memory, loaded);
	const remind = ownerPrompt(prompt) && (ownerTurns(branch) + 1) % OWNER_REMINDER_EVERY === 0;
	if (!changed && !remind && !told) return null;
	const content = [changed ? digest : "", told ?? "", remind ? OWNER_REMINDER : ""].filter(Boolean).join("\n\n");
	const kept = loaded ?? held.memory;
	return {
		content: `<momo-bot-note>\n${content}\n</momo-bot-note>`,
		digest,
		...(kept === undefined ? {} : { memory: kept }),
	};
}
