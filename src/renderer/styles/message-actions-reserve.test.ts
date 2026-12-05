import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

// A reply's action row (time, copy, quote, branch) sits absolutely at the turn's bottom, in the padding the turn keeps
// for it (`--sc-actions-reserve`). Since #69 the row is a tray (buttons inside padding and a border): a reserve still
// counted as one 28 px control left the tray 2 px inside the reply's own box (e2e/message-actions.e2e.ts).
const css = readFileSync(new URL("./components.css", import.meta.url), "utf8");
const block = (selector: string): string => {
	const start = css.indexOf(`\n${selector} {`);
	expect(start, selector).toBeGreaterThanOrEqual(0);
	return css.slice(start, css.indexOf("}", start));
};
const px = (rule: string, property: string): number => {
	const value = new RegExp(`\\n\\s*${property}:\\s*([\\d.]+)px;`).exec(rule)?.[1];
	expect(value, property).toBeDefined();
	return Number(value);
};
const tokens = readFileSync(new URL("./tokens.css", import.meta.url), "utf8");
const token = (name: string): number => Number(new RegExp(`${name}:\\s*([\\d.]+)px;`).exec(tokens)?.[1]);

describe("a reply's action row", () => {
	it("is reserved whole, with its inset, below the reply's text", () => {
		// The transcript's own rule that declares the row (others set its rhythm).
		const editorial = /\n\.omp-transcript-editorial \{[^}]*--sc-actions-reserve[^}]*\}/.exec(css)?.[0] ?? "";
		const button = px(editorial, "--sc-actions-button");
		const pad = px(editorial, "--sc-actions-tray-pad");
		const tray = block(".omp-message-actions-tray");
		expect(tray).toMatch(/padding: var\(--sc-actions-tray-pad, 2px\);/);
		expect(tray).toMatch(/border: var\(--sc-hairline\) solid /);
		expect(block(".omp-message-actions-tray > button")).toMatch(/height: var\(--sc-actions-button, 24px\);/);
		expect(editorial).toMatch(
			/--sc-actions-row: calc\(var\(--sc-actions-button\) \+ 2 \* \(var\(--sc-actions-tray-pad\) \+ 1px\)\);/,
		);
		expect(editorial).toMatch(/--sc-actions-reserve: calc\(var\(--sc-actions-row\) \+ var\(--sc-space-0-5\)\);/);
		const inset = /bottom: var\(--sc-space-0-5\);/.test(block(".omp-transcript-editorial .omp-assistant-actions"));
		expect(inset).toBe(true);
		// 30 px of tray and its 2 px inset: the old 28 + 2 px reserve was 2 px short.
		expect(button + 2 * (pad + 1)).toBe(30);
		expect(token("--sc-space-0-5")).toBe(2);
	});

	it("holds the phone's flat row (touch draws no tray) clear of the reply's last line", () => {
		// A phone's reserve was 16 px under a 24 px button 2 px off the foot: the buttons sat 8 px over the meta line.
		const mobile = readFileSync(new URL("./mobile.css", import.meta.url), "utf8");
		const start = mobile.indexOf('\nhtml[data-shell="phone"] .omp-transcript-editorial {');
		expect(start).toBeGreaterThanOrEqual(0);
		const phone = mobile.slice(start, mobile.indexOf("}", start));
		expect(phone).toMatch(/--sc-actions-reserve: calc\(var\(--sc-actions-button\) \+ var\(--sc-space-2\)\);/);
		const editorial = /\n\.omp-transcript-editorial \{[^}]*--sc-actions-reserve[^}]*\}/.exec(css)?.[0] ?? "";
		const button = px(editorial, "--sc-actions-button");
		// The buttons and their 2 px inset fit inside the reserve, with room to spare above them.
		expect(button + token("--sc-space-2")).toBeGreaterThanOrEqual(button + token("--sc-space-0-5") + 4);
	});
});
