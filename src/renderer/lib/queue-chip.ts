/**
 * Stock's `queueChipText` for a queued message that is only pictures: the English "[Image]" (main's
 * `src/main/local/queue.ts` knows the same string). It is a placeholder, not content: nothing to edit or re-queue,
 * and never something to show a Korean reader as is.
 */
import { splitAttachedMentions } from "../../shared/file-mentions";
import { basename } from "./format";
import { translate } from "./i18n";
import { mapPictureReferences } from "./picture-references";

export const IMAGE_ONLY_CHIP = "[Image]";

/** Numbered references belong to the payload. Only the chip treats them as empty when nothing else was typed. */
export function onlyPictureReferences(text: string, imageCount: number): boolean {
	return imageCount > 0 && !mapPictureReferences(text, imageCount, () => null).trim();
}

/**
 * What a queued or held message shows as its text: its own text, or for a picture-only message the UI language's
 * word (with the count when the renderer knows more than one picture went with it).
 */
export function queueChipLabel(text: string, imageCount = 0): string {
	if (text !== IMAGE_ONLY_CHIP && text !== "" && !onlyPictureReferences(text, imageCount)) {
		const entry = splitAttachedMentions(text, "draft");
		return [entry.text, ...entry.paths.map(path => basename(path))].filter(Boolean).join("\n");
	}
	if (imageCount > 1) return translate("composerQueue.imageOnlyMany", { count: imageCount });
	return translate("composerQueue.imageOnly");
}
