import {
	closeTerminal,
	focusedTerminal,
	type PaneNode,
	paneIds,
	paneRects,
	pickTerminal,
	splitTerminal,
	type TerminalPanes,
	unsplit,
} from "../../src/renderer/lib/terminal-panes";
import type { Compare } from "./verify";

interface Tree {
	id: string;
	direction: string;
	children: Tree[];
}
function encode(node: PaneNode | null): Tree {
	if (node?.kind === "split") return { id: "", direction: node.direction, children: [encode(node.a), encode(node.b)] };
	return { id: node?.id ?? "", direction: "", children: [] };
}
function pack(layout: TerminalPanes) {
	return { root: encode(layout.root), focus: layout.focus ?? "" };
}
function trees(ids: string[]): PaneNode[] {
	if (ids.length === 1) return [{ kind: "pane", id: ids[0] }];
	const nodes: PaneNode[] = [];
	for (let i = 1; i < ids.length; i++) {
		for (const a of trees(ids.slice(0, i)))
			for (const b of trees(ids.slice(i))) {
				for (const direction of ["right", "down"] as const) nodes.push({ kind: "split", direction, a, b });
			}
	}
	return nodes;
}
export function verifyPanes(compare: Compare) {
	const layouts: TerminalPanes[] = [{ root: null, focus: null }];
	const ids = ["a", "팀", "😀", "d"];
	for (let size = 1; size <= ids.length; size++) {
		const shown = ids.slice(0, size);
		for (const root of trees(shown)) for (const focus of shown) layouts.push({ root, focus });
	}

	compare("pane_list", layouts.map(pack), (_, i) => {
		const layout = layouts[i];
		return { ids: paneIds(layout.root), focus: focusedTerminal(layout) ?? "", collapsed: pack(unsplit(layout)) };
	});

	const picks = layouts.flatMap(layout => [null, ...ids, "new"].map(id => ({ layout, id })));
	compare(
		"pane_pick",
		picks.map(({ layout, id }) => ({ layout: pack(layout), id: id ?? "" })),
		(_, i) => pack(pickTerminal(picks[i].layout, picks[i].id)),
	);

	const splits: { layout: TerminalPanes; direction: "right" | "down"; at: string | null }[] = [];
	for (const layout of layouts)
		for (const direction of ["right", "down"] as const) {
			for (const at of [null, "missing", ...paneIds(layout.root)]) splits.push({ layout, direction, at });
		}
	compare(
		"pane_split",
		splits.map(({ layout, direction, at }) => ({ layout: pack(layout), direction, at: at ?? "", id: "new" })),
		(_, i) => {
			const { layout, direction, at } = splits[i];
			return pack(splitTerminal(layout, "new", direction, at));
		},
	);

	const geometry = [...new Set(layouts.map(l => l.root))].flatMap(root =>
		[false, true].map(stack => ({ root, stack })),
	);
	compare(
		"pane_rects",
		geometry.map(({ root, stack }) => ({ root: encode(root), stack })),
		(_, i) => paneRects(geometry[i].root, geometry[i].stack),
	);

	const closeCases = layouts.flatMap(layout => {
		const listed = paneIds(layout.root);
		const closed = layout.focus ?? "gone";
		return [
			...[...listed, "gone"].map(id => ({ layout, closed: id, listed, fallback: null as string | null })),
			{ layout, closed, listed: [], fallback: "other" },
			{ layout, closed, listed: [], fallback: null },
			{ layout, closed, listed: listed.filter((_, i) => i % 2 === 0), fallback: "other" },
			{ layout, closed, listed: listed.slice(1), fallback: null },
		];
	});
	const closes = [...new Map(closeCases.map(item => [JSON.stringify(item), item])).values()];
	compare(
		"pane_close",
		closes.map(({ layout, closed, listed, fallback }) => ({
			layout: pack(layout),
			closed,
			listed,
			fallback: fallback ?? "",
		})),
		(_, i) => {
			const { layout, closed, listed, fallback } = closes[i];
			return pack(closeTerminal(layout, closed, listed, fallback));
		},
	);
}
