/**
 * Reduce visual effects (I03, Settings › Appearance, this device's): under `html[data-effects="reduced"]` no surface
 * blurs what is behind it and none lets it show through: the floating glass, an overlay's backdrop blur (the Tailwind
 * `backdrop-blur-*` utilities and the drop zone), Windows 11 Mica behind the sidebar. Reduced motion is its own
 * switch: neither rule set names the other, so the four combinations each hold.
 */
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

const STYLES = fileURLToPath(new URL(".", import.meta.url));
const css = readFileSync(join(STYLES, "global.css"), "utf8");
const all = readdirSync(STYLES)
	.filter(name => name.endsWith(".css"))
	.map(name => readFileSync(join(STYLES, name), "utf8"))
	.join("\n");

/** The declarations of the first rule whose selector list holds `selector`. */
function rule(selector: string): string {
	const at = css.indexOf(selector);
	if (at < 0) throw new Error(`${selector} not in global.css`);
	const open = css.indexOf("{", at);
	return css.slice(open + 1, css.indexOf("}", open));
}

describe("reduce visual effects", () => {
	it("takes every backdrop blur away and makes the floating glass and Mica solid", () => {
		expect(rule('html[data-effects="reduced"] *')).toMatch(/backdrop-filter:\s*none\s*!important/);
		const floating = rule('html[data-effects="reduced"] .omp-floating');
		expect(floating).toMatch(/background:\s*var\(--sc-surface-popover\)/);
		expect(rule('html[data-effects="reduced"][data-mica="true"] body')).toMatch(
			/background:\s*var\(--sc-surface-canvas\)/,
		);
		expect(rule('html[data-effects="reduced"][data-mica="true"] .omp-session-sidebar')).toMatch(
			/background:\s*var\(--sc-surface-sidebar\)/,
		);
	});

	it("turns off the large bot face's contour blur without changing its motion", () => {
		expect(all).toMatch(/html\[data-effects="reduced"\]\s*\{\s*--bot-edge-filter:\s*none;/);
		expect(all).toMatch(/\.omp-face-edge\s*\{\s*filter:\s*var\(--bot-edge-filter, blur\(4cqi\)\)/);
		// Direct filter blurs would bypass both the backdrop rule and the contour switch.
		expect(all.match(/(?<!backdrop-)filter:\s*blur/g) ?? []).toEqual([]);
	});

	it("stays apart from reduced motion, so each combination keeps both rules", () => {
		const motion = Array.from(all.matchAll(/@media \(prefers-reduced-motion: reduce\)\s*\{[\s\S]*?\n\}/g), m => m[0]);
		expect(motion.length).toBeGreaterThan(0);
		for (const block of motion) expect(block).not.toContain("data-effects");
		const effects = Array.from(all.matchAll(/html\[data-effects="reduced"\][^{]*\{[^}]*\}/g), m => m[0]).join("\n");
		expect(effects).not.toMatch(/transition|animation|--sc-duration/);
	});
});
