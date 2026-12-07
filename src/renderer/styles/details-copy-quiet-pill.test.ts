import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

// Design loop R18 (#127):
// 1. In an expanded DetailsDisclosure, placing the copy button in a flex column beside the raw `<pre>` wasted a full
//    vertical gutter (28 px on desktop, 44 px on a 390 px phone). Moving the button into an overlaid top-right slot
//    over reserved trailing padding lets `<pre>` fill the card's width while keeping the first line and touch targets clear.
// 2. When `.omp-turn-quiet-pill` ("Stopped" / "retried") wrapped onto two or more lines on a 390 px phone or desktop,
//    `border-radius: var(--sc-radius-full)` bowed into the text corners, `align-items: center` left the icon hanging
//    between lines, Korean words split mid-word, and `mt-2` pushed standalone pills 8 px past normal assistant rhythm.
const components = readFileSync(new URL("./components.css", import.meta.url), "utf8");
const mobile = readFileSync(new URL("./mobile.css", import.meta.url), "utf8");
const disclosure = readFileSync(new URL("../components/chat/cards/DetailsDisclosure.tsx", import.meta.url), "utf8");
const notice = readFileSync(new URL("../components/chat/TurnErrorNotice.tsx", import.meta.url), "utf8");

const block = (css: string, selector: string): string => {
	const start = css.indexOf(`\n${selector} {`);
	expect(start, selector).toBeGreaterThanOrEqual(0);
	return css.slice(start, css.indexOf("}", start));
};

describe("expanded DetailsDisclosure copy button overlay", () => {
	it("gives the raw text block full card width and overlays the aside at its top-right corner", () => {
		expect(block(components, ".omp-details-body")).toMatch(/position:\s*relative;/);
		expect(block(components, ".omp-details-pre--with-aside")).toMatch(
			/padding-inline-end:\s*calc\(var\(--sc-button-sm\) \+ var\(--sc-space-4\)\);/,
		);
		const aside = block(components, ".omp-details-aside");
		expect(aside).toMatch(/position:\s*absolute;/);
		expect(aside).toMatch(/top:\s*5px;/);
		expect(aside).toMatch(/inset-inline-end:\s*var\(--sc-space-2\);/);
		expect(aside).toMatch(/background:\s*var\(--sc-surface-elevated\);/);
		expect(disclosure).toContain("w-full");
		expect(disclosure).toContain('Boolean(aside) && "omp-details-pre--with-aside"');
		expect(disclosure).toContain('data-details-aside=""');
	});

	it("keeps the 32 px touch button's full 44 px reach inside the raw block with no neighbor overlap", () => {
		// On touch, a 32 px icon button reaches 6 px past each edge for 44 px: 6 px inset inside a block >= 44 px tall
		// keeps its reach flush with the block's top-right edge, clear of summary above and banner actions below.
		const pre = block(mobile, 'html[data-input="touch"] .omp-details-pre--with-aside');
		expect(pre).toMatch(/min-block-size:\s*var\(--sc-touch-target\);/);
		expect(pre).toMatch(/padding-inline-end:\s*calc\(var\(--sc-touch-target\) \+ var\(--sc-space-0-5\)\);/);
		const aside = block(mobile, 'html[data-input="touch"] .omp-details-aside');
		expect(aside).toMatch(/top:\s*var\(--sc-space-1-5\);/);
		expect(aside).toMatch(/inset-inline-end:\s*var\(--sc-space-1-5\);/);
		expect(mobile).not.toContain('html[data-shell="phone"] .omp-message-error-detail > div');
	});
});

describe("quiet turn-end pill (.omp-turn-quiet-pill) wrapping and spacing", () => {
	const pill = block(components, ".omp-turn-quiet-pill");

	it("uses a rounded box radius and balanced padding that stay tidy across multi-line wraps", () => {
		expect(pill).toMatch(/border-radius:\s*var\(--sc-radius-lg\);/);
		expect(pill).not.toMatch(/--sc-radius-full/);
		expect(pill).toMatch(/max-width:\s*100%;/);
		expect(pill).toMatch(/padding:\s*var\(--sc-space-1\) calc\(var\(--sc-space-2\) \+ var\(--sc-space-0-5\)\);/);
		expect(pill).toMatch(/line-height:\s*var\(--sc-leading-snug\);/);
		expect(pill).toMatch(/word-break:\s*keep-all;/);
		expect(pill).toMatch(/overflow-wrap:\s*anywhere;/);
	});

	it("anchors the leading icon to the first line instead of floating between wrapped lines", () => {
		expect(pill).toMatch(/align-items:\s*flex-start;/);
		expect(block(components, ".omp-turn-quiet-pill > svg")).toMatch(
			/margin-top:\s*max\(0px, calc\(\(var\(--sc-font-xs\) \* var\(--sc-leading-snug\) - var\(--sc-icon-sm\)\) \/ 2\)\);/,
		);
	});

	it("spaces pills under partial prose while keeping standalone stopped/retried turns flush with assistant rhythm", () => {
		expect(pill).toMatch(/margin-top:\s*var\(--sc-space-2\);/);
		expect(block(components, ".omp-turn-quiet-pill:first-child")).toMatch(/margin-top:\s*0;/);
		expect(notice).not.toMatch(/omp-turn-quiet-pill mt-2/);
	});
});
