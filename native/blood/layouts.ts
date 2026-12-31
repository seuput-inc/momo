import {
	findSplitLeaf,
	isSplitLeaf,
	leafKey,
	type SplitLayout,
	type SplitLeaf,
	type SplitNode,
	type SplitPath,
	splitLeaves,
	splitTabIds,
	updateSplitRatio,
} from "../../src/shared/split-layout";
import type { Compare } from "./verify";

interface Packed {
	pane: SplitLeaf | null;
	axis: string;
	ratio: number;
	children: Packed[];
}

function pack(node: SplitNode): Packed {
	if (isSplitLeaf(node)) return { pane: node, axis: "", ratio: 0, children: [] };
	return { pane: null, axis: node.axis, ratio: node.ratio, children: [pack(node.first), pack(node.second)] };
}

function layout(seed: number): SplitLayout {
	const id = `탭-${seed}`;
	const panes: SplitLeaf[] = [
		{ tabId: id },
		{ tabId: id, view: "terminal" },
		{ tabId: id + "B" },
		{ tabId: id + "C", view: "files" },
		{ tabId: id + "B", view: "preview" },
		{ tabId: id + "B", view: "terminal" },
		{ tabId: id + "D" },
		{ tabId: id + "E" },
	];
	function build(start: number, size: number): SplitLayout {
		const left = 1 + ((seed + start * 3) % (size - 1));
		const child = (at: number, n: number): SplitNode => (n === 1 ? panes[(seed + at) % panes.length] : build(at, n));
		return {
			axis: (seed + size) % 2 ? "columns" : "rows",
			ratio: [0.2, 0.375, 0.5, 0.8][(seed + start + size) % 4],
			first: child(start, left),
			second: child(start + left, size - left),
		};
	}
	return build(0, 2 + (seed % 7));
}

export function verifyLayouts(compare: Compare) {
	const trees = Array.from({ length: 224 }, (_, i) => layout(i));
	compare(
		"split_inventory",
		trees.map((node, i) => {
			const leaves = splitLeaves(node);
			return {
				node: pack(node),
				query: i % 5 === 0 ? "missing" : leafKey(leaves[Math.floor(i / 5) % leaves.length]),
			};
		}),
		({ query }, i) => {
			const node = trees[i];
			const leaves = splitLeaves(node);
			return {
				leaves,
				keys: leaves.map(leafKey),
				tabs: splitTabIds(node),
				found: findSplitLeaf(node, query) ?? null,
			};
		},
	);

	const paths: SplitPath[] = [
		[],
		["first"],
		["second"],
		["first", "second"],
		["second", "first"],
		["first", "first", "second"],
		["second", "second"],
		["second", "first", "first", "first"],
	];
	const ratios = [-2, 0, 0.199, 0.2, 0.4375, 0.8, 0.801, 4];
	compare(
		"split_ratio",
		trees.map((node, i) => ({
			node: pack(node),
			path: paths[i % paths.length],
			ratio: ratios[Math.floor(i / paths.length) % ratios.length],
		})),
		({ path, ratio }, i) => pack(updateSplitRatio(trees[i], path, ratio)),
	);
}
