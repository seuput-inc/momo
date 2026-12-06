import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { readStyles } from "./stylesheet-test-source";

// Blink keeps one invalidation set for every `:has()` that stands left of a descendant: whenever a node is inserted
// under an element such a rule matched against (its "anchor"), every descendant of the anchor that any of those rules
// names is restyled. With the shell root and the session pane as anchors and `.flex` in the set, each line a running
// command printed restyled ~150 elements (live-session audit, 27 Oct 2026). Ancestors of streaming output therefore
// carry a mark the rules read instead of a `:has()`.
const read = (relative: string): string => readFileSync(new URL(relative, import.meta.url), "utf8");
const css = readStyles("global", "components", "mobile", "work-board");

describe("no :has() anchors on what holds streaming output (perf: a restyle per streamed line)", () => {
	it("keeps the shell out of :has() anchors when laying out the title bar", () => {
		expect(css).not.toMatch(/\.omp-shell[^{,]*:has\(/);
	});

	it("reads the pane's work rail from data-work-rail, which the rail sets", () => {
		expect(css).not.toMatch(/\.omp-session-pane[^{,]*:has\(/);
		expect(css.match(/\.omp-session-pane\[data-work-rail\] :is\(/g)).toHaveLength(1);
		expect(read("../components/layout/work-rail/WorkRail.tsx")).toContain('pane.setAttribute("data-work-rail", "")');
	});

	it("finds the side panel's sheet by data-sheet-kind, which the phone's panel sheet sets", () => {
		expect(css).not.toContain("[data-sheet-panel]:has(");
		expect(css).not.toMatch(/:is\(div, span, form\)\.flex[^{}]*:has/);
		// One sheet: only a phone shows the panel as one; every wider layout docks it (panels-sidebar.md › Side panel).
		expect(read("../components/layout/PanelContainer.tsx").match(/\bkind="panel"/g)).toHaveLength(1);
		expect(read("../components/common/Sheet.tsx")).toContain("data-sheet-kind={kind}");
	});
});
