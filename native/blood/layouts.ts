import { laidOut, paneRoom, splitFits, splitGrid } from "../../src/renderer/components/layout/session-room";
import { expandedPanelWidth, fitSides, type SideInput } from "../../src/renderer/components/layout/side-widths";
import {
	findSplitLeaf,
	forgetSplitTab,
	isSplitLeaf,
	leafKey,
	mapSplitTabs,
	placeSplitLeaf,
	recallSplit,
	rememberedSplitOf,
	rememberSplit,
	type SplitLayout,
	type SplitLeaf,
	type SplitNode,
	type SplitPath,
	type SplitPlacement,
	type SplitView,
	splitLeaves,
	splitTabIds,
	updateSplitRatio,
	viewAfterPick,
	withoutSplitTab,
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

	compare(
		"split_tabs",
		trees.map((node, i) => {
			const mapping: Record<string, string> = {};
			splitTabIds(node).forEach((id, j) => {
				switch (i % 5) {
					case 0:
						break;
					case 1:
						mapping[id] = id;
						break;
					case 2:
						if (j === 0) mapping[id] = "남음";
						break;
					case 3:
						if (j % 2 === 1) mapping[id] = "new/" + id;
						break;
					default:
						mapping[id] = "새-" + j;
				}
			});
			return { node: pack(node), mapping };
		}),
		({ mapping }, i) => {
			const result = mapSplitTabs(trees[i], id => mapping[id] ?? null);
			return result && pack(result);
		},
	);

	const sides: SplitPlacement[] = ["left", "right", "top", "bottom"];
	compare(
		"split_move",
		trees.flatMap((node, i) => {
			const leaves = splitLeaves(node);
			const target = leaves[Math.floor(i / 7) % leaves.length];
			const next: SplitLeaf[] = [
				leaves[(leaves.indexOf(target) + 1) % leaves.length],
				{ tabId: "new", view: "preview" },
				{ tabId: "new", view: "files" },
				{ tabId: "new", view: "terminal" },
				target,
				{ tabId: "new" },
			];
			return [0, 1].map(offset => ({
				node: pack(node),
				target: i % 11 === 0 ? "missing" : leafKey(target),
				leaf: next[(i + 3 * offset) % next.length],
				side: sides[(Math.floor(i / 6) + offset) % 4],
			}));
		}),
		({ target, leaf, side }, i) => pack(placeSplitLeaf(trees[Math.floor(i / 2)], target, leaf, side)),
	);

	const views: SplitView[] = trees.map((tree, i) => {
		const split = i % 5 === 0 ? null : tree;
		const remembered = Array.from({ length: Math.floor(i / 5) % 4 }, (_, j) => layout(i + 300 * (j + 1)));
		// Exercise removing shared tabs before remembering the previous split.
		if (split && i % 3 === 1) remembered.push({ ...layout(i + 1200), first: { tabId: splitLeaves(split)[0].tabId } });
		return { split, remembered };
	});
	const packView = ({ split, remembered }: SplitView) => ({
		split: split && pack(split),
		remembered: remembered.map(pack),
	});
	compare(
		"split_pick",
		views.map((view, i) => {
			const owner = [view.split, view.remembered.at(0), view.remembered.at(-1), null][i % 4];
			const ids = owner ? splitTabIds(owner) : [];
			return { view: packView(view), tab: ids.length ? ids[i % ids.length] : "other" };
		}),
		({ tab }, i) => packView(viewAfterPick(views[i], tab)),
	);

	const docks: SideInput[] = [];
	for (const window of [
		360, 539, 540, 579, 580, 600, 639, 640, 759, 760, 799, 800, 819, 820, 859, 860, 879.5, 880, 1000, 1440, 2400,
	]) {
		for (const leftFixed of [0, 40]) {
			for (const panelMin of [220, 280]) {
				for (const [list, panel] of [
					[null, null],
					[null, 900],
					[550, null],
					[0, 0],
					[280, 280],
					[500, 840],
					[340.25, 476.5],
					[322.1, 416.4],
				] as const) {
					docks.push({
						window,
						list,
						panel,
						...(leftFixed ? { leftFixed } : {}),
						...(panelMin === 280 ? { panelMin } : {}),
					});
				}
			}
		}
	}
	compare("side_fit", docks, fitSides);

	const expansions = [799, 800, 879, 1001, 1365, 1440, 1920, 2400].flatMap(width =>
		[0, 0.25, 0.49999999999999994, 0.5, 0.55, 0.75, 1].flatMap(share =>
			[
				[220, 220],
				[280, width - 320],
				[320.5, width - 360],
				[440, width - 320],
			].map(([shown, limit]) => ({ width, share, shown, limit })),
		),
	);
	compare("panel_expand", expansions, ({ width, share, shown, limit }) =>
		expandedPanelWidth(shown, width, share, limit),
	);

	const axes = ["columns", "rows"] as const;
	const paneCases = axes.flatMap(axis =>
		[0.2, 1 - 0.8, 0.25, 1 / 3, 0.5, 0.625, 0.75, 0.8].flatMap(share =>
			[5, 6, 219.9921875, 220, 319.9921875, 320, 445, 645, 645.015625, 1000, 1605, 1920.125].map(size => ({
				axis,
				share,
				room: { width: size, height: size + 0.015625 },
			})),
		),
	);
	compare("pane_room", paneCases, ({ room, axis, share }) => {
		const raw = paneRoom(room, axis, share);
		return { raw, rounded: { width: laidOut(raw.width), height: laidOut(raw.height) } };
	});

	const visibility = trees.flatMap(node =>
		[
			{ width: 1280, height: 960 },
			{ width: 2560, height: 1440 },
			{ width: 5120, height: 2880 },
		].map(room => ({ node, room })),
	);
	for (const axis of axes) {
		for (const ratio of [0.2, 0.5, 0.8]) {
			const node: SplitLayout = { axis, ratio, first: { tabId: "a" }, second: { tabId: "b" } };
			for (const delta of [-1, -0.04, -0.015625, 0, 0.015625, 1]) {
				const scale = ratio === 0.5 ? 2 : 5;
				const width = axis === "columns" ? 320 * scale + 5 + delta : 320;
				const height = axis === "rows" ? 220 * scale + 5 + delta : 220;
				visibility.push({ node, room: { width, height } });
			}
		}
	}
	compare(
		"split_fits",
		visibility.map(({ node, room }) => ({ node: pack(node), room })),
		({ room }, i) => splitFits(visibility[i].node, room),
	);

	const gridRatios = new Set([1 / 3, 2 / 3, 0.2, 0.8, 0.375, 0.625]);
	for (let i = 200; i <= 800; i++) gridRatios.add(i / 1000);
	const grids = axes.flatMap(axis => Array.from(gridRatios, ratio => ({ axis, ratio })));
	compare("split_grid", grids, ({ axis, ratio }) => splitGrid(axis, ratio));

	const removals = trees.flatMap(split => [...splitTabIds(split), "missing"].map(tab => ({ split, tab })));
	compare(
		"split_without",
		removals.map(({ split, tab }) => ({ node: pack(split), tab })),
		({ tab }, i) => {
			const rest = withoutSplitTab(removals[i].split, tab);
			return rest ? pack(rest) : null;
		},
	);
	const shelves: SplitLayout[][] = [[], ...Array.from({ length: 70 }, (_, i) => trees.slice(i * 3, i * 3 + 3))];
	const lookups = shelves.flatMap(splits =>
		[
			...splits.map((split, i) => {
				const ids = splitTabIds(split);
				return ids[i % ids.length];
			}),
			"missing",
		].map(tab => ({ splits, tab })),
	);
	const packed = lookups.map(({ splits, tab }) => ({ splits: splits.map(pack), tab }));
	compare("split_owner", packed, ({ tab }, i) => {
		const found = rememberedSplitOf(lookups[i].splits, tab);
		return found ? pack(found) : null;
	});
	compare("split_forget", packed, ({ tab }, i) => forgetSplitTab(lookups[i].splits, tab).map(pack));
	const additions = shelves.flatMap((splits, i) => {
		const fresh = layout(300 + i);
		const candidates = [fresh, ...splits];
		if (splits.length) {
			const [a, b, c] = splits.map(s => splitTabIds(s)[0]);
			candidates.push({
				axis: "rows",
				ratio: 0.25,
				first: { tabId: a },
				second: { axis: "columns", ratio: 0.5, first: { tabId: b }, second: { tabId: c } },
			});
		}
		return candidates.map(next => ({ splits, next }));
	});
	compare(
		"split_remember",
		additions.map(({ splits, next }) => ({ splits: splits.map(pack), next: pack(next) })),
		(_, i) => rememberSplit(additions[i].splits, additions[i].next).map(pack),
	);
	compare("split_recall", packed, ({ tab }, i) => {
		const { split, rest } = recallSplit(lookups[i].splits, tab);
		return { split: split ? pack(split) : null, rest: rest.map(pack) };
	});
}
