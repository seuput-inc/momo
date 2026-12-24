/**
 * What the core did to a prompt's pictures and videos on their way to the model (`pool/turn_media.rs`), read back from
 * the note it left after the words: a large picture went as a smaller copy of a file kept on the session's computer,
 * and a video as one more picture of its moments. The person attached neither the copy nor that picture, so the page
 * opens the file and leaves the picture out.
 */
import type { ImageContent, MessageContent } from "../../shared/rpc-types";
import { laneNote, withoutLaneWrappers } from "./prompt-text";

const HEADING = "Attached media (added by Momo, not typed):";
const ORIGINAL = /^- Picture (\d+) is a smaller copy\. Original: "([^"\r\n]+)" \(/gm;
const MOMENTS = /^- Video "[^"\r\n]+" \([^\r\n]*\)\. Picture (\d+) shows /gm;

interface PromptMedia {
	/** Places (0-based) among the message's pictures. */
	originals: ReadonlyMap<number, string>;
	added: ReadonlySet<number>;
}

function promptMedia(text: string): PromptMedia | undefined {
	const note = laneNote(text);
	const at = note.indexOf(HEADING);
	if (at === -1) return undefined;
	const lines = note.slice(at);
	return {
		originals: new Map(Array.from(lines.matchAll(ORIGINAL), match => [Number(match[1]) - 1, match[2]])),
		added: new Set(Array.from(lines.matchAll(MOMENTS), match => Number(match[1]) - 1)),
	};
}

function attached<T extends { type: string }>(blocks: readonly T[], media: PromptMedia): T[] {
	let place = 0;
	return blocks.flatMap(block => {
		if (block.type !== "image") return [block];
		const at = place++;
		if (media.added.has(at)) return [];
		const path = media.originals.get(at);
		return [path ? { ...block, path } : block];
	});
}

/** A user message's blocks as the person attached them; the same list when the core changed nothing. */
export function attachedBlocks(content: MessageContent[]): MessageContent[] {
	for (const block of content) {
		const media = block.type === "text" ? promptMedia(block.text) : undefined;
		if (media) return attached(content, media);
	}
	return content;
}

/** A queued or withdrawn message as the person wrote it: its words and pictures without what the core added. */
export function ownMessage<T extends { text: string; images?: ImageContent[] }>(message: T): T {
	const text = withoutLaneWrappers(message.text);
	if (text === message.text) return message;
	const media = promptMedia(message.text);
	if (!media || !message.images) return { ...message, text };
	return { ...message, text, images: attached(message.images, media) };
}
