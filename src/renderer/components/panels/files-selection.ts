/**
 * The Files panel's selection of several entries, the move of that selection into a folder and the undo of moves
 * (F02). Pure: the panel owns the state and sends the moves through `fs.mutate` `move`, which answers each entry on
 * its own; the history keeps only the entries that actually moved, so an undo moves back exactly those.
 *
 * The selection modes (replace, toggle, range, additive range) and the bounded undo stack follow Orca's file
 * explorer (stablyai/orca, src/renderer/src/components/right-sidebar/file-explorer/selection/
 * file-explorer-selection.ts and mutations/fileExplorerUndoRedo.ts, useFileExplorerMoveDrop.ts; MIT,
 * THIRD_PARTY_NOTICES.txt).
 */
import type { IpcFsMoved, IpcFsMoveItem, IpcFsMutateResult, IpcFsMutation } from "../../../shared/ipc-types";

/** A tree row's id: `file:<path>` or `dir:<path>`, the path workspace-relative and `/`-separated. */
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

function parentOf(path: string): string {
	const slash = path.lastIndexOf("/");
	return slash < 0 ? "" : path.slice(0, slash);
}

function under(path: string, folder: string): boolean {
	return folder === "" || path === folder || path.startsWith(`${folder}/`);
}

/**
 * The items that move `ids` into `folder` ("" is the project folder): an entry already there, the folder itself or
 * one of its parents, and an entry inside another moved folder (it moves with that folder) are left out.
 */
export function moveItems(ids: Iterable<EntryId>, folder: string): IpcFsMoveItem[] {
	const paths = [...new Set([...ids].map(entryPath))].filter(path => path !== "");
	const folders = new Set([...ids].filter(id => id.startsWith("dir:")).map(entryPath));
	return paths
		.filter(path => parentOf(path) !== folder)
		.filter(path => !under(folder, path))
		.filter(path => ![...folders].some(other => other !== path && path.startsWith(`${other}/`)))
		.map(path => ({ path, parent: folder }));
}

/** One move as the panel keeps it for undo: only the entries that moved, from where to where. */
export interface MoveStep {
	/**
	 * `id`: the entry's identity as it moved, which its undo names so another entry at that path is never taken;
	 * `parentId`: the folder it left, so its undo never lands in another folder that took that folder's name.
	 */
	moved: Array<{ from: string; to: string; id?: string; parentId?: string }>;
}

/** What `fs.mutate` `move` answered, split into what moved (and where) and what stayed (with why). */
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

/** The most steps the panel can undo (Orca's explorer keeps the same). */
export const MAX_UNDO_STEPS = 50;

/**
 * The panel's undo history of moves, one per tab and project folder (a new one starts with another, so an answer
 * that lands after a switch never reaches the new one). `undo` moves each entry of the newest step from where it
 * went back into its old folder, naming the entry it moved and the folder it left: the core refuses one whose old
 * place is taken (`exists`), whose place now holds another entry (`entry_changed`) or whose old folder is another
 * folder now (`folder_changed`). Such an entry stays on the history as a smaller step, and the person is told.
 */
export class MoveHistory {
	#steps: MoveStep[] = [];

	get size(): number {
		return this.#steps.length;
	}

	/** Records what one move moved; the step, which a toast's Undo names, or null when nothing moved. */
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

	/**
	 * Undo `only` (the step a move's toast was shown for, wherever it is on the history; nothing when it is no longer
	 * there) or else the newest step, through `mutate`; what went back and what could not. A step that could not go
	 * back keeps its place. Throws what `mutate` throws.
	 */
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
			// The link may have dropped before or after the host moved anything: keep the step, nothing is known.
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
