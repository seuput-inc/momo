/**
 * The Files editor's drafts the disk does not hold yet, kept in the page's storage so they outlive the page (F01, the
 * review of 1 Dec 2026, B2): a reload, a restart or a toast pushed out by newer ones never takes them. One entry per
 * file, keyed by whose computer the file is on (`snapshotNs`: this one, or a paired host's), the tab's folder and the
 * path as the editor names it, holding the draft and the version of the file it was typed on. `FileEditorSaves`
 * writes it while a conflict or a failed write holds the draft and when the editor closes with it, and removes it
 * once a save writes it, a Reload takes the disk's text or the person discards it.
 *
 * Not the snapshot cache: that one scrubs and evicts what it holds, and a draft is kept whole until it is resolved.
 * A draft the storage cannot take (a full or refused storage) is still offered on the closing editor's toast.
 */
import { snapshotNs } from "../../../lib/snapshot-cache";
import type { KeptDraft, KeptDraftStore } from "./file-editor-saves";

const PREFIX = "momo.keptDraft.1.";

function pageStorage(): Storage | null {
	try {
		// Safari's private mode and a locked-down profile throw on access.
		return typeof localStorage === "undefined" ? null : localStorage;
	} catch {
		return null;
	}
}

function keyOf(device: string | undefined, cwd: string, path: string): string {
	return `${PREFIX}${JSON.stringify([snapshotNs(device), cwd, path])}`;
}

function readAt(key: string): KeptDraft | null {
	try {
		const raw = pageStorage()?.getItem(key);
		if (!raw) return null;
		const value = JSON.parse(raw) as Partial<KeptDraft> | null;
		if (typeof value?.base !== "string" || typeof value.draft !== "string") return null;
		return { base: value.base, draft: value.draft };
	} catch {
		return null;
	}
}

/** The kept draft of one file. */
export function keptDrafts(device: string | undefined, cwd: string, path: string): KeptDraftStore {
	const key = keyOf(device, cwd, path);
	return {
		read: () => readAt(key),
		write: kept => {
			try {
				const storage = pageStorage();
				if (!storage) return false;
				storage.setItem(key, JSON.stringify({ base: kept.base, draft: kept.draft }));
				return true;
			} catch {
				return false;
			}
		},
		clear: () => {
			try {
				pageStorage()?.removeItem(key);
			} catch {
				// Nothing kept where the storage cannot be reached.
			}
		},
	};
}

/** The file has a kept draft: its viewer opens in the editor, which brings the draft back. */
export function hasKeptDraft(device: string | undefined, cwd: string, path: string): boolean {
	return readAt(keyOf(device, cwd, path)) !== null;
}
