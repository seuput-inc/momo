import { describe, expect, it } from "vitest";
import { closeTerminal, NO_PANES, paneIds, paneRects, pickTerminal, splitTerminal, unsplit } from "./terminal-panes";

describe("terminal panes", () => {
	it("splits the pane a split was asked from, not the one in focus", () => {
		// a | b, b in focus; the person splits a from its own menu.
		const two = splitTerminal(pickTerminal(NO_PANES, "a"), "b", "right");
		expect(two.focus).toBe("b");
		const three = splitTerminal(two, "c", "down", "a");
		expect(three.root).toEqual({
			kind: "split",
			direction: "right",
			a: { kind: "split", direction: "down", a: { kind: "pane", id: "a" }, b: { kind: "pane", id: "c" } },
			b: { kind: "pane", id: "b" },
		});
		expect(three.focus).toBe("c");
		// A pane closed while the new terminal started: the pane in focus splits instead.
		const late = splitTerminal(two, "d", "down", "gone");
		expect(paneIds(late.root)).toEqual(["a", "b", "d"]);
	});

	it("a pick focuses a terminal already shown and otherwise puts it in the pane in focus", () => {
		const one = pickTerminal(NO_PANES, "a");
		expect(one).toEqual({ root: { kind: "pane", id: "a" }, focus: "a" });
		const split = splitTerminal(one, "b", "down");
		expect(split).toEqual({
			root: { kind: "split", direction: "down", a: { kind: "pane", id: "a" }, b: { kind: "pane", id: "b" } },
			focus: "b",
		});
		expect(pickTerminal(split, "a")).toMatchObject({ focus: "a" });
		expect(paneIds(pickTerminal(split, "c").root)).toEqual(["a", "c"]);
		expect(unsplit(pickTerminal(split, "a"))).toEqual({ root: { kind: "pane", id: "a" }, focus: "a" });
	});

	it("splits any pane again, right or down, with no count of its own (Orca's split)", () => {
		let layout = pickTerminal(NO_PANES, "a");
		layout = splitTerminal(layout, "b", "right");
		layout = splitTerminal(layout, "c", "down");
		layout = splitTerminal(pickTerminal(layout, "a"), "d", "down");
		expect(paneIds(layout.root)).toEqual(["a", "d", "b", "c"]);
		expect(layout.root).toEqual({
			kind: "split",
			direction: "right",
			a: { kind: "split", direction: "down", a: { kind: "pane", id: "a" }, b: { kind: "pane", id: "d" } },
			b: { kind: "split", direction: "down", a: { kind: "pane", id: "b" }, b: { kind: "pane", id: "c" } },
		});
		for (const id of ["e", "f", "g", "h"]) layout = splitTerminal(layout, id, "right");
		expect(paneIds(layout.root)).toHaveLength(8);
		expect(layout.focus).toBe("h");
	});

	it("a closed pane gives its place and the focus to the pane beside it, or the panel to the terminal that took its tab", () => {
		const two = splitTerminal(pickTerminal(NO_PANES, "a"), "b", "right");
		expect(closeTerminal(two, "b", ["a", "c"], "c")).toEqual({ root: { kind: "pane", id: "a" }, focus: "a" });
		expect(closeTerminal(pickTerminal(NO_PANES, "a"), "a", ["c"], "c")).toEqual({
			root: { kind: "pane", id: "c" },
			focus: "c",
		});
		expect(closeTerminal(pickTerminal(NO_PANES, "a"), "a", [], null)).toEqual(NO_PANES);
		// A terminal no pane shows leaves the panes as they are.
		expect(closeTerminal(two, "z", ["a", "b"], "a")).toBe(two);
		// Nested: c's sibling b takes its place and the focus; a keeps its pane.
		const three = splitTerminal(splitTerminal(pickTerminal(NO_PANES, "a"), "b", "right"), "c", "down");
		const closed = closeTerminal(three, "c", ["a", "b"], "a");
		expect(closed).toEqual({
			root: { kind: "split", direction: "right", a: { kind: "pane", id: "a" }, b: { kind: "pane", id: "b" } },
			focus: "b",
		});
		// A pane out of focus closes without moving the focus.
		expect(closeTerminal(three, "a", ["b", "c"], "b").focus).toBe("c");
	});

	it("lays every pane out as a sibling, halving each split, stacked on a phone", () => {
		let layout = splitTerminal(pickTerminal(NO_PANES, "a"), "b", "right");
		layout = splitTerminal(layout, "c", "down");
		expect(paneRects(layout.root)).toEqual([
			{ id: "a", left: 0, top: 0, width: 50, height: 100, edge: null },
			{ id: "b", left: 50, top: 0, width: 50, height: 50, edge: "left" },
			{ id: "c", left: 50, top: 50, width: 50, height: 50, edge: "top" },
		]);
		expect(paneRects(layout.root, true).map(rect => [rect.id, rect.top, rect.height, rect.edge])).toEqual([
			["a", 0, 50, null],
			["b", 50, 25, "top"],
			["c", 75, 25, "top"],
		]);
		expect(paneRects(null)).toEqual([]);
	});
});
