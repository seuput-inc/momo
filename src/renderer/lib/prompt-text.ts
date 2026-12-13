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

export function readAgentPrompt(text: string) {
	const agent = parseAgentMessage(text.trim().replaceAll("\r\n", "\n"));
	return (
		agent && {
			...agent,
			body: agent.body.replace(/^(?:\[momo dispatch [^\]\n]+\]|\[momo request [^\]\n]+\])\s*$/gm, "").trim(),
		}
	);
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

/** The same reading text appears in transcript previews, copy and quote. */
export function promptDisplayText(text: string): string {
	const parts: string[] = [];
	let rest = withoutLaneWrappers(text);
	let mail = readMailPrefix(rest);
	while (mail) {
		parts.push(mail.body);
		rest = mail.rest;
		mail = readMailPrefix(rest);
	}
	parts.push(readAgentPrompt(rest)?.body ?? rest);
	return parts.filter(Boolean).join("\n\n");
}
