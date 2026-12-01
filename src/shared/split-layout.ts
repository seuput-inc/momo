/**
 * A window's split: a binary tree of panes (Orca's tab-group split tree, stablyai/orca d75eb51
 * `TabGroupSplitNodeTree.tsx`, MIT). A leaf is a session tab's chat, or one of that tab's views (its Files document,
 * its terminals, its Preview) laid out beside the chats. The tree has no product cap on its panes: a window shows one
 * pane with the switcher where a pane would have less than its 320 px (`session-room.ts` `splitFits`).
 * `MAX_SPLIT_LEAVES` only bounds what a stored or sent record may hold.
 */
export type SplitAxis = "columns" | "rows";
export type SplitPlacement = "left" | "right" | "top" | "bottom";
/** A tab's view shown as a pane of the split; absent on a leaf = the tab's chat. */
export type PaneView = "files" | "terminal" | "preview";
export const PANE_VIEWS: readonly PaneView[] = ["files", "terminal", "preview"];
/**
 * Views drawn by one surface per window (the Files editor's state, the native Preview view): a split holds at most one
 * leaf of each, and while it does the side panel does not draw that view.
 */
export const WINDOW_SINGLE_VIEWS: ReadonlySet<PaneView> = new Set(["files", "preview"]);
export interface SplitLeaf {
	tabId: string;
	view?: PaneView;
}
export type SplitNode = SplitLeaf | SplitLayout;
export interface SplitLayout {
	axis: SplitAxis;
	ratio: number;
	first: SplitNode;
	second: SplitNode;
}
export type SplitPath = readonly ("first" | "second")[];

/** Bound on the leaves a stored or sent split may hold (a malformed or hostile record), not a product cap. */
export const MAX_SPLIT_LEAVES = 64;

export function isSplitLeaf(node: SplitNode): node is SplitLeaf {
	return "tabId" in node;
}

/** A pane's identity in its split: the tab's id for its chat, the tab's id and the view's for a view. */
export function leafKey(leaf: SplitLeaf): string {
	return leaf.view ? `${leaf.tabId}#${leaf.view}` : leaf.tabId;
}

function asLeaf(value: string | SplitLeaf): SplitLeaf {
	return typeof value === "string" ? { tabId: value } : value;
}

/** The panes in reading order (left before right, top before bottom). */
export function splitLeaves(node: SplitNode): SplitLeaf[] {
	return isSplitLeaf(node) ? [node] : [...splitLeaves(node.first), ...splitLeaves(node.second)];
}

/** The sessions a split shows, each once, in the order of their first pane. */
export function splitTabIds(node: SplitNode): string[] {
	return [...new Set(splitLeaves(node).map(leaf => leaf.tabId))];
}

export function findSplitLeaf(node: SplitNode, key: string): SplitLeaf | undefined {
	return splitLeaves(node).find(leaf => leafKey(leaf) === key);
}

/** Each leaf becomes what `map` says (null drops it); a split that loses one side is the other. */
export function mapSplitLeaves(node: SplitNode, map: (leaf: SplitLeaf) => SplitNode | null): SplitNode | null {
	if (isSplitLeaf(node)) return map(node);
	const first = mapSplitLeaves(node.first, map);
	const second = mapSplitLeaves(node.second, map);
	return first && second ? { ...node, first, second } : (first ?? second);
}

/** Each leaf's session renamed by `resolve` (null drops the leaf); its view stays. */
export function mapSplitTabs(node: SplitNode, resolve: (tabId: string) => string | null): SplitNode | null {
	return mapSplitLeaves(node, leaf => {
		const tabId = resolve(leaf.tabId);
		return tabId === null ? null : leaf.view ? { tabId, view: leaf.view } : { tabId };
	});
}

export function asSplitLayout(node: SplitNode | null): SplitLayout | null {
	return node && !isSplitLeaf(node) ? node : null;
}

export function splitForPlacement(
	target: string | SplitLeaf,
	next: string | SplitLeaf,
	placement: SplitPlacement,
): SplitLayout {
	const before = placement === "left" || placement === "top";
	const kept = asLeaf(target);
	const added = asLeaf(next);
	return {
		axis: placement === "left" || placement === "right" ? "columns" : "rows",
		ratio: 0.5,
		first: before ? added : kept,
		second: before ? kept : added,
	};
}

/** `node` with the pane `key` taken out; a split left with one pane is that pane (null: nothing left). */
export function removeSplitLeaf(node: SplitNode, key: string): SplitNode | null {
	return mapSplitLeaves(node, leaf => (leafKey(leaf) === key ? null : leaf));
}

/**
 * `leaf` placed beside the pane `targetKey` on its `placement` side, the target's track split in half. A pane already
 * in the tree moves there (the same pane, never a copy); a window-single view's other leaf leaves first. Unchanged
 * when the target is not a pane of `node` or is the leaf itself.
 */
export function placeSplitLeaf(
	node: SplitNode,
	targetKey: string,
	leaf: SplitLeaf,
	placement: SplitPlacement,
): SplitNode {
	const key = leafKey(leaf);
	if (key === targetKey || !findSplitLeaf(node, targetKey)) return node;
	const single = leaf.view && WINDOW_SINGLE_VIEWS.has(leaf.view) ? leaf.view : null;
	const rest = mapSplitLeaves(node, candidate =>
		leafKey(candidate) === key || (single !== null && candidate.view === single) ? null : candidate,
	);
	if (!rest || !findSplitLeaf(rest, targetKey)) return node;
	return (
		mapSplitLeaves(rest, candidate =>
			leafKey(candidate) === targetKey ? splitForPlacement(candidate, leaf, placement) : candidate,
		) ?? node
	);
}

/** Boundary validation of a leaf: a session id and, for a view, a known one. */
function readSplitLeaf(value: { tabId: string }): SplitLeaf | null {
	if (!("view" in value) || value.view === undefined) return { tabId: value.tabId };
	return PANE_VIEWS.includes(value.view as PaneView) ? { tabId: value.tabId, view: value.view as PaneView } : null;
}

/**
 * Read-only boundary validation; legacy two-pane records migrate here once. A record is refused whole (null) when a
 * pane repeats, a view is unknown, or it holds more than `MAX_SPLIT_LEAVES` panes: the window then shows its focused
 * session alone, never a half-read layout.
 */
export function readSplitNode(value: unknown, depth = 0): SplitNode | null {
	if (!value || typeof value !== "object" || depth > MAX_SPLIT_LEAVES) return null;
	if ("tabId" in value && typeof value.tabId === "string") return readSplitLeaf(value as { tabId: string });
	if (!("axis" in value) || (value.axis !== "columns" && value.axis !== "rows")) return null;
	if (!("ratio" in value) || typeof value.ratio !== "number" || !Number.isFinite(value.ratio)) return null;
	const first =
		"firstTabId" in value && typeof value.firstTabId === "string"
			? { tabId: value.firstTabId }
			: "first" in value
				? readSplitNode(value.first, depth + 1)
				: null;
	const second =
		"secondTabId" in value && typeof value.secondTabId === "string"
			? { tabId: value.secondTabId }
			: "second" in value
				? readSplitNode(value.second, depth + 1)
				: null;
	if (!first || !second) return null;
	const node: SplitLayout = { axis: value.axis, ratio: Math.min(0.8, Math.max(0.2, value.ratio)), first, second };
	const keys = splitLeaves(node).map(leafKey);
	return keys.length <= MAX_SPLIT_LEAVES && new Set(keys).size === keys.length ? node : null;
}

export function updateSplitRatio(node: SplitLayout, path: SplitPath, ratio: number): SplitLayout {
	const [side, ...rest] = path;
	if (!side) return { ...node, ratio: Math.min(0.8, Math.max(0.2, ratio)) };
	const child = node[side];
	return isSplitLeaf(child) ? node : { ...node, [side]: updateSplitRatio(child, rest, ratio) };
}

/** Which panes a close-scope command closes (Orca's `useTabGroupCloseScopeCommands`). */
export type CloseScope = "others" | "left" | "right";

/**
 * The keys a close of `scope` around `key` takes, from `order` (the panes or tabs as they are drawn): every other one,
 * or those before or after it. Empty when `key` is not in `order`.
 */
export function closeScopeKeys(order: readonly string[], key: string, scope: CloseScope): string[] {
	const at = order.indexOf(key);
	if (at < 0) return [];
	if (scope === "others") return order.filter(candidate => candidate !== key);
	return scope === "left" ? order.slice(0, at) : order.slice(at + 1);
}

/** Cap on remembered splits per window (a split holds at least two of the window's tabs). */
const MAX_REMEMBERED_SPLITS = 16;

/**
 * Take `tabId` (its chat and its views) out of `split`; a split left with one pane dissolves (null).
 * Sizes of the surviving panes keep their ratios.
 */
export function withoutSplitTab(split: SplitLayout, tabId: string): SplitLayout | null {
	return asSplitLayout(mapSplitLeaves(split, leaf => (leaf.tabId === tabId ? null : leaf)));
}

/** The remembered split `tabId` belongs to (a session is in at most one). */
export function rememberedSplitOf(splits: readonly SplitLayout[], tabId: string): SplitLayout | undefined {
	return splits.find(split => splitTabIds(split).includes(tabId));
}

/** Drop `tabId` from its remembered split (closed tab, deleted session, a pane taken elsewhere). */
export function forgetSplitTab(splits: readonly SplitLayout[], tabId: string): SplitLayout[] {
	const owner = rememberedSplitOf(splits, tabId);
	if (!owner) return [...splits];
	const rest = withoutSplitTab(owner, tabId);
	return splits.flatMap(split => (split !== owner ? [split] : rest ? [rest] : []));
}

/** Remember `split` as the home of its sessions: they leave any other remembered split first. */
export function rememberSplit(splits: readonly SplitLayout[], split: SplitLayout): SplitLayout[] {
	let next = [...splits];
	for (const tabId of splitTabIds(split)) next = forgetSplitTab(next, tabId);
	return [...next, split];
}

/** Take the remembered split `tabId` belongs to out of `splits` for display. */
export function recallSplit(
	splits: readonly SplitLayout[],
	tabId: string,
): { split: SplitLayout | null; rest: SplitLayout[] } {
	const split = rememberedSplitOf(splits, tabId) ?? null;
	return { split, rest: splits.filter(candidate => candidate !== split) };
}

/**
 * Boundary validation of remembered splits. `resolve` maps a stored leaf to
 * the tab id it stands for (null = the tab is gone); `claimed` holds the
 * sessions already placed (the visible split) and grows with every kept
 * split, so a session ends up in at most one.
 */
export function readRememberedSplits(
	value: unknown,
	resolve: (tabId: string) => string | null,
	claimed: Set<string>,
): SplitLayout[] {
	if (!Array.isArray(value)) return [];
	const kept: SplitLayout[] = [];
	for (const candidate of value) {
		if (kept.length >= MAX_REMEMBERED_SPLITS) break;
		const parsed = readSplitNode(candidate);
		if (!parsed) continue;
		const split = asSplitLayout(
			mapSplitTabs(parsed, source => {
				const id = resolve(source);
				return id !== null && !claimed.has(id) ? id : null;
			}),
		);
		if (!split) continue;
		const keys = splitLeaves(split).map(leafKey);
		if (new Set(keys).size !== keys.length) continue;
		for (const id of splitTabIds(split)) claimed.add(id);
		kept.push(split);
	}
	return kept;
}

export interface SplitView {
	/** The split on screen (null = one session shown alone). */
	split: SplitLayout | null;
	/** Splits remembered but off screen. */
	remembered: SplitLayout[];
}

/**
 * What the window shows once `tabId` is picked from outside the panes (sidebar
 * row, ⌘-number, tab overview, ⌃⇥ switcher, session picker):
 * - a pane of the visible split: only the focus moves, the split stays;
 * - a member of a remembered split: that split comes back as it was and the
 *   split that was on screen is remembered in turn;
 * - anything else: the visible split is remembered and `tabId` shows alone.
 * A pick never replaces a pane's session.
 */
export function viewAfterPick(view: SplitView, tabId: string): SplitView {
	if (view.split && splitTabIds(view.split).includes(tabId)) return view;
	const { split, rest } = recallSplit(view.remembered, tabId);
	return { split, remembered: view.split ? rememberSplit(rest, view.split) : rest };
}
