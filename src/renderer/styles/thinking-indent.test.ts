import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

// An opened reasoning trace reads under its headline's words, past the glyph (chat/reasoning/ReasoningRow.tsx). The
// indent was a literal 1.375rem (22 px) beside a 14 px glyph and its 6 px gap: the trace stood 2 px right of the
// headline at 1400 px and at 390 px alike (#88).
const css = readFileSync(new URL("./components.css", import.meta.url), "utf8");
const tokens = readFileSync(new URL("./tokens.css", import.meta.url), "utf8");
const row = readFileSync(new URL("../components/chat/reasoning/ReasoningRow.tsx", import.meta.url), "utf8");
const token = (name: string): number => Number(new RegExp(`${name}:\\s*([\\d.]+)px;`).exec(tokens)?.[1]);

describe("an opened reasoning trace", () => {
	it("is indented by the headline's glyph and gap, so its text starts where the headline's does", () => {
		const start = css.indexOf("\n.omp-thinking-body {");
		expect(start).toBeGreaterThanOrEqual(0);
		const body = css.slice(start, css.indexOf("}", start));
		expect(body).toMatch(/padding-inline-start: calc\(var\(--sc-icon-sm\) \+ var\(--sc-space-1-5\)\);/);
		// The headline those two tokens describe: a `--sc-icon-sm` glyph, then `gap-1.5`, with no inline padding.
		const header = /className="(omp-thinking-header [^"]*)"/.exec(row)?.[1] ?? "";
		expect(header.split(" ")).toContain("gap-1.5");
		expect(header).not.toMatch(/(^| )p[xsel]?-/);
		expect(row).toMatch(/className="omp-thinking-icon size-\(--sc-icon-sm\) shrink-0"/);
		expect(token("--sc-icon-sm") + token("--sc-space-1-5")).toBe(20);
	});
});
