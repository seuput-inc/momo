/**
 * Which terminals the Terminal panel shows and which has the keyboard: Orca's pane split (FT9/FM58, the owner's
 * decision to widen it, 1 Dec 2026): a tree in which any pane splits again, right or down, into the pane and a new
 * one, with no count of its own (Orca's `splitManagedPane` keeps none either; a pane too small to read is the person's
 * to close). The tab strip picks the terminal of the pane in focus; a terminal already in a pane only takes the focus;
 * a closed pane gives its place to its sibling.
 */
export type SplitDirection = "right" | "down";

export type PaneNode =
	| { kind: "pane"; id: string }
	| { kind: "split"; direction: SplitDirection; a: PaneNode; b: PaneNode };

export interface TerminalPanes {
	root: PaneNode | null;
	/** The terminal in focus: the one the tab strip, the toolbar and the key bar act on. */
	focus: string | null;
}

export const NO_PANES: TerminalPanes = { root: null, focus: null };

export function focusedTerminal(layout: TerminalPanes): string | null {
	return layout.focus;
}

/** Every terminal a pane shows, in reading order (left before right, top before bottom). */
export function paneIds(node: PaneNode | null): string[] {
	if (!node) return [];
	return node.kind === "pane" ? [node.id] : [...paneIds(node.a), ...paneIds(node.b)];
}

/** `node` with the pane of `id` replaced by what `replace` makes of it. */
function mapPane(node: PaneNode, id: string, replace: (pane: PaneNode) => PaneNode | null): PaneNode | null {
	if (node.kind === "pane") return node.id === id ? replace(node) : node;
	const a = mapPane(node.a, id, replace);
	const b = mapPane(node.b, id, replace);
	if (a === node.a && b === node.b) return node;
	// A pane that went leaves its sibling in the split's place.
	if (!a) return b;
	if (!b) return a;
	return { ...node, a, b };
}

/** Show `id`: focus its pane, or put it in the pane in focus. Null shows nothing. */
export function pickTerminal(layout: TerminalPanes, id: string | null): TerminalPanes {
	if (id === null) return NO_PANES;
	if (paneIds(layout.root).includes(id)) return layout.focus === id ? layout : { ...layout, focus: id };
	if (!layout.root || !layout.focus) return { root: { kind: "pane", id }, focus: id };
	return { root: mapPane(layout.root, layout.focus, () => ({ kind: "pane", id })), focus: id };
}

/**
 * `id` (a new terminal) beside the pane of `at` (the one a pane's own menu split), or the pane in focus when `at` is
 * not shown (it closed while the terminal started); that pane splits in two and the new one takes the focus.
 */
export function splitTerminal(
	layout: TerminalPanes,
	id: string,
	direction: SplitDirection,
	at: string | null = layout.focus,
): TerminalPanes {
	if (!layout.root || !layout.focus) return { root: { kind: "pane", id }, focus: id };
	const target = at !== null && paneIds(layout.root).includes(at) ? at : layout.focus;
	return {
		root: mapPane(layout.root, target, pane => ({
			kind: "split",
			direction,
			a: pane,
			b: { kind: "pane", id },
		})),
		focus: id,
	};
}

/** Only the pane in focus. */
export function unsplit(layout: TerminalPanes): TerminalPanes {
	return layout.focus === null ? NO_PANES : { root: { kind: "pane", id: layout.focus }, focus: layout.focus };
}

/**
 * `layout` after `closed` went, `listed` being the terminals left in order: its pane goes and its sibling takes its
 * place and the focus when it had it; a panel left with no pane shows `fallback` (the terminal that took the closed
 * tab's place). A pane whose terminal is no longer listed goes too.
 */
export function closeTerminal(
	layout: TerminalPanes,
	closed: string,
	listed: readonly string[],
	fallback: string | null,
): TerminalPanes {
	const shown = paneIds(layout.root);
	const gone = shown.filter(id => id === closed || !listed.includes(id));
	if (gone.length === 0) return layout;
	// The pane in focus going hands the focus to the pane beside it (its sibling's first).
	const beside = layout.focus && layout.root ? siblingOf(layout.root, layout.focus) : null;
	let root = layout.root;
	for (const id of gone) root = root && mapPane(root, id, () => null);
	const left = paneIds(root);
	if (left.length === 0)
		return fallback === null ? NO_PANES : { root: { kind: "pane", id: fallback }, focus: fallback };
	if (layout.focus && left.includes(layout.focus)) return { root, focus: layout.focus };
	return { root, focus: paneIds(beside).find(id => left.includes(id)) ?? left[0] ?? null };
}

/** The subtree beside the pane of `id`, or null when it is the root or absent. */
function siblingOf(node: PaneNode, id: string): PaneNode | null {
	if (node.kind === "pane") return null;
	if (node.a.kind === "pane" && node.a.id === id) return node.b;
	if (node.b.kind === "pane" && node.b.id === id) return node.a;
	return siblingOf(node.a, id) ?? siblingOf(node.b, id);
}

/** Where one pane sits in the panel, in percent of its width and height, and which of its edges draws a line. */
export interface PaneRect {
	id: string;
	left: number;
	top: number;
	width: number;
	height: number;
	/** The pane follows another to its left (a line on its left edge) or above (on its top edge). */
	edge: "left" | "top" | null;
}

/**
 * Every pane's place, the tree's splits halving their space (stacked on a phone, `stack`): the panes are laid out as
 * siblings, so a split never moves a running terminal into a new element (which would start its screen again).
 */
export function paneRects(node: PaneNode | null, stack = false): PaneRect[] {
	const out: PaneRect[] = [];
	const walk = (item: PaneNode, left: number, top: number, width: number, height: number, edge: PaneRect["edge"]) => {
		if (item.kind === "pane") {
			out.push({ id: item.id, left, top, width, height, edge });
			return;
		}
		if (item.direction === "down" || stack) {
			walk(item.a, left, top, width, height / 2, edge);
			walk(item.b, left, top + height / 2, width, height / 2, "top");
		} else {
			walk(item.a, left, top, width / 2, height, edge);
			walk(item.b, left + width / 2, top, width / 2, height, "left");
		}
	};
	if (node) walk(node, 0, 0, 100, 100, null);
	return out;
}
