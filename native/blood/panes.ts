import {
	focusedTerminal,
	type PaneNode,
	paneIds,
	pickTerminal,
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
}
