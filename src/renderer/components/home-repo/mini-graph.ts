/** The open document's neighbours, one link away, placed around it. The index's links already hold all of it. */
import type { HomeEdge, HomeNode } from "../../../shared/home-repo";
import { missingName } from "./graph-model";
import { normalized } from "./wiki-links";

export interface Neighbour {
	id: string;
	/** Null for a page nobody wrote. */
	path: string | null;
	title: string;
	/** The open document links to it. */
	out: boolean;
	/** It links to the open document. */
	in: boolean;
	replaced: boolean;
}

export interface PlacedNeighbour extends Neighbour {
	/** Share of the width, from the left. */
	x: number;
	/** Pixels from the top. */
	y: number;
}

export interface MiniGraph {
	neighbours: PlacedNeighbour[];
	/** Neighbours that found no place. */
	more: number;
	total: number;
	height: number;
	centre: number;
}

/** More than this around one point cannot be read in a side pane. */
export const NEIGHBOUR_LIMIT = 8;

export function neighboursOf(
	path: string,
	nodes: readonly HomeNode[],
	links: readonly HomeEdge[],
	backlinks: readonly HomeEdge[],
): Neighbour[] {
	const known = new Map(nodes.map(node => [node.path, node]));
	const found = new Map<string, Neighbour>();
	const add = (id: string, target: string | null, title: string, way: "in" | "out", replaced: boolean) => {
		const held = found.get(id) ?? { id, path: target, title, in: false, out: false, replaced: false };
		held[way] = true;
		held.replaced ||= replaced;
		found.set(id, held);
	};
	const replaces = ({ kind }: HomeEdge) => kind === "supersedes" || kind === "superseded_by";
	for (const edge of links) {
		if (edge.target === path) continue;
		const name = missingName(edge.rawTarget);
		if (edge.target)
			add(edge.target, edge.target, known.get(edge.target)?.title ?? edge.target, "out", replaces(edge));
		else if (name) add(`missing:${normalized(name)}`, null, name, "out", false);
	}
	for (const edge of backlinks)
		if (edge.source !== path)
			add(edge.source, edge.source, known.get(edge.source)?.title ?? edge.source, "in", replaces(edge));
	const rank = (item: Neighbour) => (item.path === null ? 3 : item.in && item.out ? 0 : item.out ? 1 : 2);
	return [...found.values()].sort((a, b) => rank(a) - rank(b) || a.title.localeCompare(b.title));
}

/** Pages it links to stand on the right, pages that link here on the left, and both ways between them. */
export function miniGraph(all: readonly Neighbour[]): MiniGraph {
	const shown = all.slice(0, NEIGHBOUR_LIMIT);
	const side = (item: Neighbour) => (item.in && item.out ? 1 : item.out ? 0 : 2);
	const ordered = [...shown].sort((a, b) => side(a) - side(b));
	const few = ordered.length <= 3;
	const [centre, reach] = few ? [50, 32] : [66, 46];
	return {
		neighbours: ordered.map((item, at) => {
			// Clockwise, with the first one just right of the top.
			const angle = ((at + 0.5) / ordered.length) * 2 * Math.PI - Math.PI / 2;
			return { ...item, x: 0.5 + Math.cos(angle) * 0.35, y: centre + Math.sin(angle) * reach };
		}),
		more: all.length - shown.length,
		total: all.length,
		height: few ? 104 : 134,
		centre,
	};
}
