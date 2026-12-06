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

/** The same reading text appears in transcript previews, copy and quote. */
export function promptDisplayText(text: string): string {
	const parts: string[] = [];
	let rest = text;
	let mail = readMailPrefix(rest);
	while (mail) {
		parts.push(mail.body);
		rest = mail.rest;
		mail = readMailPrefix(rest);
	}
	parts.push(readAgentPrompt(rest)?.body ?? rest);
	return parts.filter(Boolean).join("\n\n");
}
