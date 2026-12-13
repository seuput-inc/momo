import { parseAgentMessage } from "../../shared/agent-control";

/** Native lanes may journal a report as model input, followed by a routing instruction.
 * Passive reports precede the actual prompt, separated by a blank line. */
export function readMailPrefix(text: string) {
	const match = /^\s*(?:\[(momo-mail:[^\]\r\n]+)\]\s*)?<momo-mail\b([^>]*)>([\s\S]*?)<\/momo-mail>/.exec(text);
	if (!match) return null;
	// The generated instruction, when present, occupies the same paragraph as the closing tag.
	const tail = text.slice(match[0].length);
	const next = /\r?\n[ \t]*\r?\n/.exec(tail);
	const attrs = new Map(Array.from(match[2].matchAll(/\s([\w-]+)="([^"]*)"/g), m => [m[1], m[2]]));
	return {
		id: match[1],
		session: attrs.get("from"),
		from: attrs.get("title") || attrs.get("from") || "",
		kind: attrs.get("kind") || "note",
		body: match[3].trim(),
		rest: next ? tail.slice(next.index + next[0].length).trimStart() : "",
	};
}

// The router supplies names separately from its excerpts. A procedure may
// itself contain titles, examples and even other skills' instructions.
const ROUTED = /(?:^|\n)<momo-routed-skills>([^\r\n]+)<\/momo-routed-skills>\r?\n/g;

export function skillNames(value: unknown): string[] {
	if (
		!Array.isArray(value) ||
		value.length > 3 ||
		!value.every((name): name is string => typeof name === "string" && /^[a-z0-9-]{1,64}$/.test(name))
	)
		return [];
	return [...new Set(value)];
}

function routing(text: string, worker = false) {
	// The opener may have quoted a marker in the task itself. Only the last
	// marker before the router's appended excerpts can end a worker brief.
	const marker = Array.from(text.matchAll(ROUTED)).at(-1);
	if (worker && marker && !text.startsWith("Relevant skill excerpts (", marker.index + marker[0].length)) return;
	if (!marker) return;
	try {
		const names = skillNames(JSON.parse(marker[1]));
		if (names.length) return { names, start: marker.index };
	} catch {
		// A clipped prompt has no reliable skill list.
	}
}

export function readAgentPrompt(text: string) {
	const agent = parseAgentMessage(text.trim().replaceAll("\r\n", "\n"));
	if (!agent) return null;
	const body = agent.body.replace(/^(?:\[momo dispatch [^\]\n]+\]|\[momo request [^\]\n]+\])\s*$/gm, "").trim();
	const route = routing(body, true);
	return { ...agent, body: route ? body.slice(0, route.start).trimEnd() : body, routedSkills: route?.names };
}

/** Match the sender's original echo even if a routed stock prompt arrives first on a history page. */
export function withoutRoutedNote(text: string): string {
	return text.includes("<momo-routed-skills>") ? text.replace(BOT_NOTE, "") : text;
}

/** Stock bot notes and worker briefs are journaled as part of the user message. */
export function promptSkills(text: string): string[] {
	if (!text.includes("<momo-routed-skills>")) return [];
	const note = BOT_NOTE.exec(text);
	const bot = note && routing(note[0]);
	if (bot) return bot.names;
	return promptParts(text).agent?.routedSkills ?? [];
}

const WORKER_CONTRACT = /^\s*<momo-worker>\r?\n[\s\S]*?\r?\n<\/momo-worker>(?:\r?\n[ \t]*\r?\n|\s*$)/;
const BOT_NOTE = /(?:^|\r?\n[ \t]*\r?\n)<momo-bot-note>\r?\n[\s\S]*?\r?\n<\/momo-bot-note>\s*$/;

/**
 * A prompt without what a lane of another backend wrapped around it on its way to the model: the worker contract
 * ahead of it and the bot note (`<momo-bot-note>`) after it. The backend's stored conversation keeps the message as it
 * was sent, so a transcript read back from it (a resume, a journal, a paired host's tail) carried both, and the owner's
 * bubble showed the bot's digest under their words (#252).
 */
export function withoutLaneWrappers(text: string): string {
	return text.replace(WORKER_CONTRACT, "").replace(BOT_NOTE, "");
}

function promptParts(text: string) {
	const parts: string[] = [];
	let rest = withoutLaneWrappers(text);
	let mail = readMailPrefix(rest);
	while (mail) {
		parts.push(mail.body);
		rest = mail.rest;
		mail = readMailPrefix(rest);
	}
	return { parts, rest, agent: readAgentPrompt(rest) };
}

/** The same reading text appears in transcript previews, copy and quote. */
export function promptDisplayText(text: string): string {
	const { parts, rest, agent } = promptParts(text);
	parts.push(agent?.body ?? rest);
	return parts.filter(Boolean).join("\n\n");
}
