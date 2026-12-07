/**
 * Files panel multi-selection, folder moves, and bounded move undo history (F02).
 *
 * Selection modes and bounded undo stack follow Orca's file explorer (stablyai/orca,
 * file-explorer-selection.ts / fileExplorerUndoRedo.ts / useFileExplorerMoveDrop.ts; MIT, THIRD_PARTY_NOTICES.txt).
 */
import type { IpcFsMoved, IpcFsMoveItem, IpcFsMutateResult, IpcFsMutation } from "../../../shared/ipc-types";

/** A tree row's id: `file:<path>` or `dir:<path>`, workspace-relative and `/`-separated. */
export type EntryId = string;

export interface FilesSelection {
	picked: ReadonlySet<EntryId>;
	/** Where a Shift range starts. */
	anchor: EntryId | null;
}

export const NO_SELECTION: FilesSelection = { picked: new Set(), anchor: null };

export type SelectionMode = "replace" | "toggle" | "range" | "additiveRange";

/** ⌘ on macOS (Ctrl elsewhere) toggles a row, Shift extends from the anchor, both add a range. */
export function selectionMode(
	modifiers: { shiftKey?: boolean; metaKey?: boolean; ctrlKey?: boolean },
	mac: boolean,
): SelectionMode {
	const toggle = mac ? modifiers.metaKey : modifiers.ctrlKey;
	if (modifiers.shiftKey && toggle) return "additiveRange";
	if (modifiers.shiftKey) return "range";
	return toggle ? "toggle" : "replace";
}

/** The selection after a click on `id` in `mode`; `ordered` is the rows as the tree shows them. */
export function updateSelection(
	current: FilesSelection,
	ordered: readonly EntryId[],
	id: EntryId,
	mode: SelectionMode,
): FilesSelection {
	if (mode === "replace") return { picked: new Set([id]), anchor: id };
	if (mode === "toggle") {
		const picked = new Set(current.picked);
		if (picked.has(id)) picked.delete(id);
		else picked.add(id);
		return { picked, anchor: picked.has(id) ? id : (ordered.find(row => picked.has(row)) ?? null) };
	}
	const anchor = current.anchor && ordered.includes(current.anchor) ? current.anchor : id;
	const from = ordered.indexOf(anchor);
	const to = ordered.indexOf(id);
	const range = from < 0 || to < 0 ? [id] : ordered.slice(Math.min(from, to), Math.max(from, to) + 1);
	const picked = new Set(mode === "additiveRange" ? current.picked : []);
	for (const row of range) picked.add(row);
	return { picked, anchor };
}

export function entryPath(id: EntryId): string {
	return id.slice(id.indexOf(":") + 1);
}

export function parentOf(path: string): string {
	const slash = path.lastIndexOf("/");
	return slash < 0 ? "" : path.slice(0, slash);
}

/** `path` is `folder` or lies inside it (workspace-relative, `/`-separated). */
export function isWithin(path: string, folder: string): boolean {
	return path === folder || path.startsWith(`${folder}/`);
}

/**
 * The items that move `ids` into `folder` ("" is the project folder): skips entries already there,
 * `folder` itself or its ancestors, and entries inside another moved folder.
 */
export function moveItems(ids: Iterable<EntryId>, folder: string): IpcFsMoveItem[] {
	const all = [...ids];
	const paths = [...new Set(all.map(entryPath))].filter(Boolean);
	const folders = [...new Set(all.filter(id => id.startsWith("dir:")).map(entryPath))];
	return paths
		.filter(
			path =>
				parentOf(path) !== folder &&
				!(path === "" || isWithin(folder, path)) &&
				!folders.some(other => other !== path && path.startsWith(`${other}/`)),
		)
		.map(path => ({ path, parent: folder }));
}

export interface MoveStep {
	/** `id` and `parentId` pin the entry and source folder so undo never touches a replacement. */
	moved: Array<{ from: string; to: string; id?: string; parentId?: string }>;
}

/** Splits a `move` result into moved entries and failures. */
export function moveOutcome(result: IpcFsMutateResult): { moved: MoveStep["moved"]; failed: IpcFsMoved[] } {
	const moved: MoveStep["moved"] = [];
	const failed: IpcFsMoved[] = [];
	for (const item of result.moves ?? []) {
		if (item.to === undefined) failed.push(item);
		else if (item.to !== item.path)
			moved.push({
				from: item.path,
				to: item.to,
				...(item.id ? { id: item.id } : {}),
				...(item.parentId ? { parentId: item.parentId } : {}),
			});
	}
	return { moved, failed };
}

export const MAX_UNDO_STEPS = 50;

/** Bounded per-project move undo stack; entries that fail to restore remain on the stack. */
export class MoveHistory {
	#steps: MoveStep[] = [];

	get size(): number {
		return this.#steps.length;
	}

	record(moved: MoveStep["moved"]): MoveStep | null {
		if (moved.length === 0) return null;
		const step = { moved };
		this.#steps.push(step);
		if (this.#steps.length > MAX_UNDO_STEPS) this.#steps.shift();
		return step;
	}

	clear(): void {
		this.#steps = [];
	}

	async undo(
		mutate: (mutation: IpcFsMutation) => Promise<IpcFsMutateResult>,
		only?: MoveStep,
	): Promise<{ restored: MoveStep["moved"]; failed: IpcFsMoved[] } | null> {
		const at = only ? this.#steps.indexOf(only) : this.#steps.length - 1;
		const step = at >= 0 ? this.#steps[at] : undefined;
		if (!step) return null;
		this.#steps.splice(at, 1);
		const keep = (kept: MoveStep) => this.#steps.splice(Math.min(at, this.#steps.length), 0, kept);
		let result: IpcFsMutateResult;
		try {
			result = await mutate({
				op: "move",
				items: step.moved.map(({ from, to, id, parentId }) => ({
					path: to,
					parent: parentOf(from),
					...(id ? { id } : {}),
					...(parentId ? { parentId } : {}),
				})),
			});
		} catch (cause) {
			keep(step);
			throw cause;
		}
		if (!result.ok || !result.moves) {
			keep(step);
			return {
				restored: [],
				failed: step.moved.map(({ to }) => ({ path: to, error: result.error, code: result.code })),
			};
		}
		const restored: MoveStep["moved"] = [];
		const left: MoveStep["moved"] = [];
		result.moves.forEach((item, index) => {
			const entry = step.moved[index];
			if (!entry) return;
			if (item.to === undefined) left.push(entry);
			else restored.push({ from: entry.to, to: item.to });
		});
		if (left.length > 0) keep({ moved: left });
		return { restored, failed: result.moves.filter(item => item.to === undefined) };
	}
}
