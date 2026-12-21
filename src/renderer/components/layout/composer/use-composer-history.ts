/**
 * Prompt history in the composer (stores/input-history.ts): ↑/↓ recall, the ⌃R search's pick, and recording a
 * draft Esc clears. While entries show, the draft and its pictures wait in the history's stash.
 */
import { useEffect, useRef } from "react";
import { historyDraft, historyImages, rememberHistoryImages } from "../../../lib/history-images";
import { parseComposerMode } from "../../../lib/input-modes";
import { expandPasteMarkers } from "../../../lib/paste-blobs";
import type { TabRpc } from "../../../lib/tab-rpc";
import { type DraftFile, type DraftPictureSlot, useComposerStore } from "../../../stores/composer";
import { type InputHistoryContext, useInputHistoryStore } from "../../../stores/input-history";
import { withDraftFiles } from "./composer-files";

export interface ComposerHistory {
	/**
	 * ↑ (`older`) or ↓ at the field's caret: as in a terminal, ↑ recalls an older entry only with the caret at
	 * position 0, ↓ a newer one (and finally the stashed draft) only with the caret at the very end. True when an
	 * entry (or the draft) was placed.
	 */
	recallAdjacent: (older: boolean, field: HTMLTextAreaElement, text: string) => boolean;
	/** A ⌃R pick replaces the draft the way ↑ does. */
	pick: (prompt: string, text: string) => void;
	/** Keep a draft that is about to be cleared (its paste markers expanded). */
	record: (text: string) => void;
}

export function useComposerHistory({
	rpc,
	ready,
	cwd,
	owner,
	device,
	pictureSlots,
	setPictureSlots,
	placeDraft,
}: {
	rpc: TabRpc;
	/** The tab's bridge is ready: the history is read from its machine then. */
	ready: boolean;
	cwd: string;
	/** `${tabId}:${sessionId}`: the composer the browsing belongs to. */
	owner: string;
	device: string | undefined;
	/** The draft's picture strip: unread saved pictures step aside with the ready ones. */
	pictureSlots: DraftPictureSlot[];
	setPictureSlots: (next: DraftPictureSlot[]) => void;
	placeDraft: (next: string, caret: number) => void;
}): ComposerHistory {
	/** The draft's picture strip while ↑/↓ shows history entries (restored on the way back). */
	const files = useComposerStore(s => s.files);
	const setFiles = useComposerStore(s => s.setFiles);
	const navFiles = useRef<DraftFile[]>([]);
	const navDraftImages = useRef<DraftPictureSlot[]>([]);

	// Refresh from this tab's omp machine when its bridge is ready.
	useEffect(() => {
		if (ready) void useInputHistoryStore.getState().hydrate(rpc, device);
	}, [rpc, ready, device]);

	const context: InputHistoryContext = { cwd, owner, device };
	/** ↑/↓ (or a ⌃R pick) is showing history entries for this composer, the draft waiting in the stash. */
	const browsing = () => {
		const history = useInputHistoryStore.getState();
		return (
			history.navIndex !== -1 &&
			history.navContext?.owner === context.owner &&
			history.navContext?.cwd === context.cwd &&
			history.navContext?.device === context.device
		);
	};
	/**
	 * Show a history entry the history store moved to: the draft's own pictures step aside while
	 * browsing and come back with it, an entry brings the pictures it was sent with.
	 */
	const showRecalled = (recalled: string, wasBrowsing: boolean, caret: number) => {
		if (!wasBrowsing) {
			navDraftImages.current = pictureSlots;
			navFiles.current = files;
		}
		const backToDraft = useInputHistoryStore.getState().navIndex === -1;
		setPictureSlots(backToDraft ? navDraftImages.current : [...historyImages(recalled)]);
		const entry = backToDraft ? { draft: recalled, files: navFiles.current } : historyDraft(recalled);
		setFiles(entry.files);
		placeDraft(entry.draft, Math.min(caret, entry.draft.length));
	};

	return {
		recallAdjacent: (older, field, text) => {
			const caretStart = field.selectionStart ?? 0;
			const caretEnd = field.selectionEnd ?? caretStart;
			const history = useInputHistoryStore.getState();
			const wasBrowsing = browsing();
			const recalled =
				older && caretEnd === 0
					? history.prev(text, context)
					: !older && caretStart === text.length
						? history.next(context)
						: undefined;
			if (recalled === undefined) return false;
			showRecalled(recalled, wasBrowsing, older ? 0 : recalled.length);
			return true;
		},
		pick: (prompt, text) => {
			// The draft and its pictures wait in the history's stash (↓ brings them back), and Cmd/Ctrl+Z
			// restores the text.
			const wasBrowsing = browsing();
			if (useInputHistoryStore.getState().recall(prompt, text, context))
				showRecalled(prompt, wasBrowsing, prompt.length);
			else {
				const entry = historyDraft(prompt);
				setFiles(entry.files);
				placeDraft(entry.draft, entry.draft.length);
			}
		},
		record: text => {
			const body = expandPasteMarkers(text);
			const attachments = parseComposerMode(text.trim()) ? [] : files;
			const prompt = withDraftFiles(body, attachments);
			if (attachments.length) rememberHistoryImages(prompt, [], attachments, body);
			useInputHistoryStore.getState().record(prompt, cwd, rpc, device);
		},
	};
}
