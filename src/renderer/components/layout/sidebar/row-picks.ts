/**
 * The rows ⌘/Ctrl- and Shift-click picked, whose menu acts on them all (Orca
 * worktree-list/navigation/use-selection.ts:66). One device's list holds picks at a time: this computer's (`LOCAL_ROWS`)
 * or a paired host's (its device id), since archiving and deleting act on one computer.
 */
import type { MouseEvent as ReactMouseEvent } from "react";
import { create } from "zustand";

export const LOCAL_ROWS = "local";

const NO_PICKS: ReadonlySet<string> = new Set();

interface RowPicks {
	list: string | null;
	paths: ReadonlySet<string>;
	/** Where a Shift-click's run starts: the last row picked or opened. */
	anchor: string | null;
}

const useRowPicksStore = create<RowPicks>(() => ({ list: null, paths: NO_PICKS, anchor: null }));

/** The picked rows of `list`, by session path. */
export const usePickedRows = (list: string): ReadonlySet<string> =>
	useRowPicksStore(state => (state.list === list ? state.paths : NO_PICKS));

/** Forgets the picks; whether there were any. */
export function clearPicks(): boolean {
	if (useRowPicksStore.getState().paths.size === 0) return false;
	useRowPicksStore.setState({ paths: NO_PICKS });
	return true;
}

/**
 * ⌘/Ctrl-click adds a stored row to the picked rows or drops it, Shift-click picks the run from the last pick (else
 * the session in view, `shown`); a plain click forgets them and opens the row. `rows` are the list's stored rows in
 * the order they are drawn. Answers whether the click only picked.
 */
export function pickRow(input: {
	list: string;
	path: string;
	pickable: boolean;
	event: Pick<ReactMouseEvent, "metaKey" | "ctrlKey" | "shiftKey">;
	rows: () => readonly string[];
	shown: string | undefined;
}): boolean {
	const { list, path, pickable, event, shown } = input;
	const toggle = event.metaKey || event.ctrlKey;
	if (!pickable || !(toggle || event.shiftKey)) {
		clearPicks();
		useRowPicksStore.setState({ list, anchor: pickable ? path : null });
		return false;
	}
	const state = useRowPicksStore.getState();
	const { paths, anchor } = state.list === list ? state : { paths: NO_PICKS, anchor: null };
	const rows = input.rows();
	const from = rows.indexOf(anchor ?? shown ?? "");
	const to = rows.indexOf(path);
	if (event.shiftKey && from !== -1 && to !== -1) {
		const run = rows.slice(Math.min(from, to), Math.max(from, to) + 1);
		useRowPicksStore.setState({
			list,
			anchor: anchor ?? shown ?? null,
			paths: new Set([...(toggle ? paths : []), ...run]),
		});
		return true;
	}
	// The first ⌘-click keeps the row in view picked too, as Orca's selection starts from it.
	const next = new Set(paths.size === 0 ? (shown !== undefined && rows.includes(shown) ? [shown] : []) : paths);
	if (!next.delete(path)) next.add(path);
	useRowPicksStore.setState({ list, anchor: path, paths: next });
	return true;
}
