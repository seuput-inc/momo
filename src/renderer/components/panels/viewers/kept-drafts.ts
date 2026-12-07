/**
 * The Files editor's drafts the disk does not hold yet, kept in localStorage so they outlive
 * page reloads (F01, B2). Keyed by device namespace, cwd, and path.
 */
import { snapshotNs } from "../../../lib/snapshot-cache";
import type { KeptDraft, KeptDraftStore } from "./file-editor-saves";

const PREFIX = "momo.keptDraft.1.";
const keyOf = (device: string | undefined, cwd: string, path: string) =>
	`${PREFIX}${JSON.stringify([snapshotNs(device), cwd, path])}`;

function withStorage<T>(fallback: T, run: (storage: Storage) => T): T {
	try {
		return typeof localStorage === "undefined" ? fallback : run(localStorage);
	} catch {
		return fallback;
	}
}

function readAt(key: string): KeptDraft | null {
	return withStorage<KeptDraft | null>(null, storage => {
		const raw = storage.getItem(key);
		if (!raw) return null;
		const value = JSON.parse(raw) as Partial<KeptDraft> | null;
		return typeof value?.base === "string" && typeof value.draft === "string"
			? { base: value.base, draft: value.draft }
			: null;
	});
}

/** The kept draft of one file. */
export function keptDrafts(device: string | undefined, cwd: string, path: string): KeptDraftStore {
	const key = keyOf(device, cwd, path);
	return {
		read: () => readAt(key),
		write: kept =>
			withStorage(false, storage => {
				storage.setItem(key, JSON.stringify({ base: kept.base, draft: kept.draft }));
				return true;
			}),
		clear: () =>
			withStorage(undefined, storage => {
				storage.removeItem(key);
			}),
	};
}

/** The file has a kept draft: its viewer opens in the editor, which brings the draft back. */
export const hasKeptDraft = (device: string | undefined, cwd: string, path: string): boolean =>
	readAt(keyOf(device, cwd, path)) !== null;
