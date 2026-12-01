import { describe, expect, it } from "vitest";
import {
	closeScopeKeys,
	forgetSplitTab,
	leafKey,
	MAX_SPLIT_LEAVES,
	mapSplitTabs,
	placeSplitLeaf,
	readRememberedSplits,
	readSplitNode,
	recallSplit,
	rememberedSplitOf,
	rememberSplit,
	removeSplitLeaf,
	type SplitLayout,
	type SplitLeaf,
	splitLeaves,
	splitTabIds,
	viewAfterPick,
	withoutSplitTab,
} from "./split-layout";

const pair = (a: string, b: string, ratio = 0.5): SplitLayout => ({
	axis: "columns",
	ratio,
	first: { tabId: a },
	second: { tabId: b },
});
const three: SplitLayout = { axis: "columns", ratio: 0.3, first: { tabId: "a" }, second: pair("b", "c") };

describe("viewAfterPick", () => {
	it("only moves focus when the pick is a pane of the visible split", () => {
		const view = { split: three, remembered: [pair("x", "y")] };
		expect(viewAfterPick(view, "b")).toBe(view);
	});

	it("shows a session outside every split alone and remembers the visible split", () => {
		const view = viewAfterPick({ split: three, remembered: [] }, "z");
		expect(view).toEqual({ split: null, remembered: [three] });
	});

	it("restores a remembered split exactly and remembers the visible one in turn", () => {
		const xy = pair("x", "y", 0.7);
		const view = viewAfterPick({ split: three, remembered: [xy] }, "y");
		expect(view.split).toBe(xy);
		expect(view.remembered).toEqual([three]);
	});

	it("restores a remembered split while a session is shown alone", () => {
		const view = viewAfterPick({ split: null, remembered: [three, pair("x", "y")] }, "c");
		expect(view.split).toBe(three);
		expect(view.remembered).toEqual([pair("x", "y")]);
	});

	it("is a no-op for a solo session in no split", () => {
		expect(viewAfterPick({ split: null, remembered: [] }, "z")).toEqual({ split: null, remembered: [] });
	});
});

describe("remembered split bookkeeping", () => {
	it("drops a session from its split and dissolves a split left with one", () => {
		expect(splitTabIds(forgetSplitTab([three], "b")[0]!)).toEqual(["a", "c"]);
		expect(forgetSplitTab([pair("x", "y")], "x")).toEqual([]);
		expect(forgetSplitTab([three], "unknown")).toEqual([three]);
		expect(withoutSplitTab(three, "a")).toEqual(pair("b", "c"));
	});

	it("keeps a session in at most one split", () => {
		const next = rememberSplit([three, pair("x", "y")], pair("c", "x"));
		expect(next.map(splitTabIds)).toEqual([
			["a", "b"],
			["c", "x"],
		]);
		expect(rememberedSplitOf(next, "y")).toBeUndefined();
	});

	it("recalls the split a session belongs to", () => {
		const xy = pair("x", "y");
		expect(recallSplit([three, xy], "x")).toEqual({ split: xy, rest: [three] });
		expect(recallSplit([three], "q")).toEqual({ split: null, rest: [three] });
	});
});

describe("readRememberedSplits", () => {
	const identity = (id: string) => id;

	it("accepts only an array and skips malformed entries", () => {
		expect(readRememberedSplits("nope", identity, new Set())).toEqual([]);
		expect(readRememberedSplits([null, 3, { axis: "rows" }, pair("a", "b")], identity, new Set())).toEqual([
			pair("a", "b"),
		]);
	});

	it("drops claimed and unknown sessions and dissolves what is left with one", () => {
		const claimed = new Set(["a"]);
		const kept = readRememberedSplits([three, pair("q", "r")], id => (id === "r" ? null : id), claimed);
		expect(kept).toEqual([pair("b", "c")]);
		expect([...claimed].sort()).toEqual(["a", "b", "c"]);
	});

	it("never lets two splits share a session", () => {
		expect(readRememberedSplits([pair("a", "b"), pair("b", "c")], identity, new Set())).toEqual([pair("a", "b")]);
	});

	it("bounds the list", () => {
		const many = Array.from({ length: 40 }, (_, index) => pair(`l${index}`, `r${index}`));
		expect(readRememberedSplits(many, identity, new Set())).toHaveLength(16);
	});
});

describe("a split past four panes, with a tab's views as panes", () => {
	const chain = (ids: string[]): SplitLayout =>
		ids.slice(2).reduce<SplitLayout>(
			(node, id, index) => ({
				axis: index % 2 ? "columns" : "rows",
				ratio: 0.5,
				first: node,
				second: { tabId: id },
			}),
			pair(ids[0]!, ids[1]!),
		);
	const files: SplitLeaf = { tabId: "a", view: "files" };

	it("reads a record of any number of panes up to the record's bound, nested both ways", () => {
		const eight = chain(["a", "b", "c", "d", "e", "f", "g", "h"]);
		expect(readSplitNode(eight)).toEqual(eight);
		const bound = chain(Array.from({ length: MAX_SPLIT_LEAVES }, (_, index) => `p${index}`));
		expect(readSplitNode(bound)).toEqual(bound);
		const past = chain(Array.from({ length: MAX_SPLIT_LEAVES + 1 }, (_, index) => `p${index}`));
		expect(readSplitNode(past)).toBeNull();
	});

	it("keeps a view leaf beside its tab's chat, and refuses an unknown view or a pane twice", () => {
		const mixed = { axis: "columns", ratio: 0.5, first: { tabId: "a" }, second: files };
		expect(readSplitNode(mixed)).toEqual(mixed);
		expect(splitTabIds(mixed as SplitLayout)).toEqual(["a"]);
		expect(readSplitNode({ ...mixed, second: { tabId: "a", view: "sketch" } })).toBeNull();
		expect(readSplitNode({ ...mixed, second: { tabId: "a", view: 3 } })).toBeNull();
		expect(readSplitNode({ ...mixed, first: files })).toBeNull();
	});

	it("moves a pane beside another (the same leaf, never a copy) and keeps one Files or Preview per split", () => {
		const three: SplitLayout = { axis: "columns", ratio: 0.5, first: pair("a", "b"), second: files };
		const moved = placeSplitLeaf(three, "a", files, "top");
		expect(splitLeaves(moved).map(leafKey)).toEqual(["a#files", "a", "b"]);
		const other: SplitLeaf = { tabId: "b", view: "files" };
		const handed = placeSplitLeaf(three, "b", other, "right");
		expect(splitLeaves(handed).map(leafKey)).toEqual(["a", "b", "b#files"]);
		// Unchanged when the target is not a pane or is the leaf itself.
		expect(placeSplitLeaf(three, "zz", files, "left")).toBe(three);
		expect(placeSplitLeaf(three, "a#files", files, "left")).toBe(three);
		const terminals = placeSplitLeaf(three, "b", { tabId: "b", view: "terminal" }, "bottom");
		expect(
			splitLeaves(placeSplitLeaf(terminals, "a", { tabId: "a", view: "terminal" }, "bottom")).map(leafKey),
		).toEqual(["a", "a#terminal", "b", "b#terminal", "a#files"]);
	});

	it("takes a pane out, and a tab out with every pane of it", () => {
		const node: SplitLayout = { axis: "columns", ratio: 0.5, first: pair("a", "b"), second: files };
		expect(removeSplitLeaf(node, "a")).toEqual({ axis: "columns", ratio: 0.5, first: { tabId: "b" }, second: files });
		expect(withoutSplitTab(node, "a")).toBeNull();
		expect(forgetSplitTab([node], "a")).toEqual([]);
	});

	it("names the panes a close scope takes in reading order", () => {
		const order = ["a", "a#files", "b", "c"];
		expect(closeScopeKeys(order, "b", "others")).toEqual(["a", "a#files", "c"]);
		expect(closeScopeKeys(order, "b", "left")).toEqual(["a", "a#files"]);
		expect(closeScopeKeys(order, "b", "right")).toEqual(["c"]);
		expect(closeScopeKeys(order, "a", "left")).toEqual([]);
		expect(closeScopeKeys(order, "zz", "others")).toEqual([]);
	});

	it("renames a remembered split's sessions with their views and keeps each session in one split", () => {
		const node: SplitLayout = { axis: "rows", ratio: 0.4, first: pair("a", "b"), second: files };
		const claimed = new Set<string>();
		const kept = readRememberedSplits([node], id => id.toUpperCase(), claimed);
		expect(kept).toEqual([
			{ axis: "rows", ratio: 0.4, first: pair("A", "B"), second: { tabId: "A", view: "files" } },
		]);
		expect([...claimed]).toEqual(["A", "B"]);
		expect(mapSplitTabs(node, id => (id === "b" ? null : id))).toEqual({
			axis: "rows",
			ratio: 0.4,
			first: { tabId: "a" },
			second: files,
		});
	});
});
