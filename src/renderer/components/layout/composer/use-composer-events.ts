/**
 * Window events other surfaces fill or drive the composer through, each for one tab (`tabId`, else the active tab):
 * `omp:insert-mention` appends an `@path` mention (the Files tree menu), `omp:fill-composer` places a text
 * and pictures (starter cards, history recall, a dequeue restore, the editor dialog, review notes, a quote), `omp:composer-action` runs
 * History / Expand / Attach (the command palette).
 */
import { type RefObject, useEffect } from "react";
import { splitAttachedMentions } from "../../../../shared/file-mentions";
import type { ImageContent } from "../../../../shared/rpc-types";
import {
	COMPOSER_ACTION_EVENT,
	type ComposerActionDetail,
	type ComposerWindowAction,
} from "../../../lib/composer-actions";
import { composerListening } from "../../../lib/composer-handoff";
import { dropReferencedPastes } from "../../../lib/paste-blobs";
import { ownMessage } from "../../../lib/prompt-media";
import {
	appendToDraft,
	type ComposerImage,
	type ComposerStore,
	offsetPictureReferences,
	prependToDraft,
	useComposerStore,
} from "../../../stores/composer";
import { sessionRuntimeStore } from "../../../stores/session-runtime-context";
import { useTabsStore } from "../../../stores/tabs";
import { fileMentionFor } from "./composer-files";

export function useComposerEvents({
	runtimeTabId,
	textareaRef,
	setText,
	setImages,
	placeDraft,
}: {
	runtimeTabId: string | null;
	textareaRef: RefObject<HTMLTextAreaElement | null>;
	setText: (next: (current: string) => string) => void;
	setImages: (next: (current: ComposerImage[]) => ComposerImage[]) => void;
	placeDraft: (next: string, caret: number) => void;
}): void {
	useEffect(() => {
		const onInsertMention = (event: Event) => {
			const detail = (event as CustomEvent<{ path?: string; tabId?: string }>).detail;
			if ((detail?.tabId ?? useTabsStore.getState().activeTabId) !== runtimeTabId) return;
			const path = detail?.path;
			if (!path) return;
			const mention = fileMentionFor(path, "");
			setText(current => `${current}${current && !current.endsWith(" ") ? " " : ""}${mention} `);
			requestAnimationFrame(() => textareaRef.current?.focus());
		};
		window.addEventListener("omp:insert-mention", onInsertMention);
		return () => window.removeEventListener("omp:insert-mention", onInsertMention);
	}, [setText, runtimeTabId, textareaRef]);

	useEffect(() => {
		const fillComposer = (event: Event) => {
			const detail = (
				event as CustomEvent<{
					text?: string;
					images?: ImageContent[];
					prepend?: boolean;
					/** A quote: after the draft (`appendToDraft`), the caret at the end. */
					append?: boolean;
					clearPastes?: boolean;
					tabId?: string;
				}>
			).detail;
			if ((detail?.tabId ?? useTabsStore.getState().activeTabId) !== runtimeTabId) return;
			const own = ownMessage({ text: detail?.text ?? "", images: detail?.images });
			const restoredImages = own.images ?? [];
			if (!own.text && restoredImages.length === 0) return;
			const composer = (sessionRuntimeStore<ComposerStore>(runtimeTabId, "composer") ?? useComposerStore).getState();
			const body = own.text;
			const entry = detail?.prepend ? splitAttachedMentions(body, "draft") : { text: body, paths: [] };
			if (entry.paths.length) composer.attachFiles(entry.paths);
			const next = offsetPictureReferences(entry.text, restoredImages.length, composer.pictureSlots.length);
			// The editor dialog writes back fully-inline text — consume the blobs.
			if (detail?.clearPastes) dropReferencedPastes(composer.draft);
			if (next) {
				// prepend (dequeue restore, review notes): the text goes ahead of any draft, TUI-style; append (a quote):
				// after it; otherwise replace (starter cards, history recall).
				const current = textareaRef.current?.value ?? composer.draft;
				const placed = detail?.prepend
					? prependToDraft(next, current)
					: detail?.append
						? appendToDraft(next, current)
						: next;
				placeDraft(placed, detail?.append ? placed.length : next.length);
			}
			if (restoredImages.length > 0) {
				setImages(current => [
					...current,
					...restoredImages.map(content => ({
						content,
						preview: `data:${content.mimeType};base64,${content.data}`,
					})),
				]);
			}
			// Orca's hand-off glow (components.css `[data-composer-glow]`): the box lights once, restarted by each fill.
			const box = textareaRef.current?.closest<HTMLElement>(".omp-composer-box");
			if (box) {
				box.removeAttribute("data-composer-glow");
				void box.offsetWidth;
				box.setAttribute("data-composer-glow", "");
				const end = (ended: AnimationEvent) => {
					if (ended.animationName !== "omp-composer-glow") return;
					box.removeAttribute("data-composer-glow");
					box.removeEventListener("animationend", end);
				};
				box.addEventListener("animationend", end);
			}
			// Focus waits a frame: the surface that sent the text (a dialog, a menu) may still
			// hand focus back as it closes. Focus keeps the caret placed above.
			requestAnimationFrame(() => {
				const el = textareaRef.current;
				if (!el) return;
				if (useTabsStore.getState().activeTabId !== runtimeTabId) return;
				el.focus();
			});
		};
		window.addEventListener("omp:fill-composer", fillComposer);
		const stopListening = runtimeTabId ? composerListening(runtimeTabId) : null;
		return () => {
			window.removeEventListener("omp:fill-composer", fillComposer);
			stopListening?.();
		};
	}, [placeDraft, setImages, runtimeTabId, textareaRef]);
}

/** The palette's History, Expand and Attach rows (`lib/composer-actions.ts`), answered by this tab's composer. */
export function useComposerActionEvents(
	runtimeTabId: string | null,
	onAction: (action: ComposerWindowAction) => void,
): void {
	useEffect(() => {
		const handle = (event: Event) => {
			const detail = (event as CustomEvent<ComposerActionDetail>).detail;
			if ((detail?.tabId ?? useTabsStore.getState().activeTabId) !== runtimeTabId) return;
			onAction(detail.action);
		};
		window.addEventListener(COMPOSER_ACTION_EVENT, handle);
		return () => window.removeEventListener(COMPOSER_ACTION_EVENT, handle);
	}, [runtimeTabId, onAction]);
}
