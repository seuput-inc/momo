/**
 * Attachments that went out with a prompt, so ↑/↓ prompt history brings them back
 * with its text. Stock HistoryStorage keeps text only; this renderer-run map
 * (keyed by stock's own prompt key) holds the files and images of the latest sends.
 */

import { splitAttachedMentions } from "../../shared/file-mentions";
import type { ComposerImage, DraftFile } from "../stores/composer";
import { promptKey } from "../stores/input-history";

/** Sends whose pictures are kept (oldest dropped first): base64 previews are large. */
const LIMIT = 30;
const byPrompt = new Map<string, { images: readonly ComposerImage[]; files: DraftFile[]; text: string }>();

export function rememberHistoryImages(
	prompt: string,
	images: readonly ComposerImage[],
	files: DraftFile[] = [],
	text = prompt,
): void {
	const key = promptKey(prompt);
	byPrompt.delete(key);
	if (!images.length && !files.length) return;
	byPrompt.set(key, { images, files, text });
	if (byPrompt.size > LIMIT) {
		const oldest = byPrompt.keys().next().value;
		if (oldest !== undefined) byPrompt.delete(oldest);
	}
}

/** The pictures sent with this prompt, or none. */
export function historyImages(prompt: string): readonly ComposerImage[] {
	return byPrompt.get(promptKey(prompt))?.images ?? [];
}

export function historyDraft(prompt: string) {
	const held = byPrompt.get(promptKey(prompt));
	if (held?.files.length) return { draft: held.text, files: held.files };
	const { text, paths } = splitAttachedMentions(prompt, "draft");
	return { draft: text, files: paths };
}

export function clearHistoryImages(): void {
	byPrompt.clear();
}
