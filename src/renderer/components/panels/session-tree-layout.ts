/**
 * Session tree layout: hand-rolled layered tidy-tree (depth rows top→bottom,
 * parents centered horizontally on their children) for `get_session_tree`.
 */

export const SESSION_ROOT_ID = "__session_root__";
export const TREE_NODE_WIDTH = 232;
/** Fits the head row and two preview lines up to an 18 px reading size. */
export const TREE_NODE_HEIGHT = 88;
export const TREE_ROOT_HEIGHT = 30;
const TREE_GAP_X = 28;
const TREE_GAP_Y = 48;
const TREE_PAD = 20;

export type SessionTreeRole = "user" | "assistant" | "system";

export interface SessionTreeEntry {
	entryId: string;
	parentId: string | null;
	role: SessionTreeRole;
	textPreview: string;
	timestamp: number;
	label?: string;
	onActiveBranch: boolean;
	isLeaf: boolean;
}

export interface SessionTreeResult {
	tree: SessionTreeEntry[];
	activeLeafId: string | null;
}

export interface SessionTreeLayoutNode {
	id: string;
	entry: SessionTreeEntry | null;
	depth: number;
	x: number;
	y: number;
}

export interface SessionTreeLayoutEdge {
	id: string;
	parentId: string;
	childId: string;
}

export interface SessionTreeLayout {
	nodes: SessionTreeLayoutNode[];
	edges: SessionTreeLayoutEdge[];
	width: number;
	height: number;
	forkCount: number;
	nodeCount: number;
}

/** Layered tidy-tree layout using explicit stacks so arbitrarily deep chains never overflow the call stack. */
export function buildSessionTreeLayout(entries: SessionTreeEntry[]): SessionTreeLayout {
	const byId = new Map(entries.map(entry => [entry.entryId, entry]));
	const parentOf = new Map<string, string>();
	for (const entry of entries) {
		const p = entry.parentId;
		parentOf.set(entry.entryId, p !== null && p !== entry.entryId && byId.has(p) ? p : SESSION_ROOT_ID);
	}

	// Break any parent cycle in linear time by attaching the cycle-closing node to the synthetic root.
	const settled = new Set<string>([SESSION_ROOT_ID]);
	for (const entry of entries) {
		const path: string[] = [];
		const onPath = new Set<string>();
		let cursor = entry.entryId;
		while (!settled.has(cursor)) {
			if (onPath.has(cursor)) {
				parentOf.set(cursor, SESSION_ROOT_ID);
				break;
			}
			onPath.add(cursor);
			path.push(cursor);
			cursor = parentOf.get(cursor) ?? SESSION_ROOT_ID;
		}
		for (const id of path) settled.add(id);
	}

	const childrenOf = new Map<string, string[]>();
	for (const entry of entries) {
		const parent = parentOf.get(entry.entryId) ?? SESSION_ROOT_ID;
		const siblings = childrenOf.get(parent);
		if (siblings) siblings.push(entry.entryId);
		else childrenOf.set(parent, [entry.entryId]);
	}

	const depthOf = new Map<string, number>([[SESSION_ROOT_ID, 0]]);
	const order: string[] = [];
	const pending = [SESSION_ROOT_ID];
	while (pending.length > 0) {
		const id = pending.pop() as string;
		order.push(id);
		const kids = childrenOf.get(id) ?? [];
		const depth = (depthOf.get(id) ?? 0) + 1;
		for (let i = kids.length - 1; i >= 0; i--) {
			const kid = kids[i] as string;
			depthOf.set(kid, depth);
			pending.push(kid);
		}
	}

	let leafCount = 0;
	const slotOf = new Map<string, number>();
	for (const id of order) if (!childrenOf.has(id)) slotOf.set(id, leafCount++);
	for (let i = order.length - 1; i >= 0; i--) {
		const id = order[i] as string;
		const kids = childrenOf.get(id);
		if (kids) slotOf.set(id, ((slotOf.get(kids[0] as string) ?? 0) + (slotOf.get(kids.at(-1) as string) ?? 0)) / 2);
	}

	const colPitch = TREE_NODE_WIDTH + TREE_GAP_X;
	const rowPitch = TREE_NODE_HEIGHT + TREE_GAP_Y;
	const nodes: SessionTreeLayoutNode[] = [
		{
			id: SESSION_ROOT_ID,
			entry: null,
			depth: 0,
			x: TREE_PAD + (slotOf.get(SESSION_ROOT_ID) ?? 0) * colPitch,
			y: TREE_PAD,
		},
	];
	const edges: SessionTreeLayoutEdge[] = [];
	let maxDepth = 0;
	let forkCount = 0;
	for (const entry of entries) {
		const depth = depthOf.get(entry.entryId) ?? 1;
		maxDepth = Math.max(maxDepth, depth);
		if ((childrenOf.get(entry.entryId)?.length ?? 0) > 1) forkCount++;
		nodes.push({
			id: entry.entryId,
			entry,
			depth,
			x: TREE_PAD + (slotOf.get(entry.entryId) ?? 0) * colPitch,
			y: TREE_PAD + depth * rowPitch,
		});
		const parentId = parentOf.get(entry.entryId) ?? SESSION_ROOT_ID;
		edges.push({ id: `${parentId}->${entry.entryId}`, parentId, childId: entry.entryId });
	}

	return {
		nodes,
		edges,
		width: TREE_PAD * 2 + Math.max(1, leafCount) * colPitch - TREE_GAP_X,
		height: TREE_PAD * 2 + maxDepth * rowPitch + TREE_NODE_HEIGHT,
		forkCount,
		nodeCount: entries.length,
	};
}

/** Vertical cubic edge from parent bottom-center to child top-center. */
export function sessionTreeEdgePath(x1: number, y1: number, x2: number, y2: number): string {
	const bend = Math.max(20, (y2 - y1) / 2);
	return `M ${x1} ${y1} C ${x1} ${y1 + bend}, ${x2} ${y2 - bend}, ${x2} ${y2}`;
}
