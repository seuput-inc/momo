import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

// Design loop R17 (#124):
// 1. In a desktop window a failed turn's card that stacked a countdown and the raw text kept its actions beside the
//    column, centred on its height: they hung between the countdown and the details and squeezed the countdown onto
//    two lines.
// 2. Under a finger the details toggle (25 px) reaches 10 px past each edge, but stood 8 px under the countdown, 4 px
//    over the raw text and 13 px over the actions (which reach 10 px up): its hit area covered all three.
const components = readFileSync(new URL("./components.css", import.meta.url), "utf8");
const mobile = readFileSync(new URL("./mobile.css", import.meta.url), "utf8");
const disclosure = readFileSync(new URL("../components/chat/cards/DetailsDisclosure.tsx", import.meta.url), "utf8");
const banner = readFileSync(new URL("../components/common/Banner.tsx", import.meta.url), "utf8");

const block = (css: string, selector: string): string => {
	const start = css.indexOf(`\n${selector} {`);
	expect(start, selector).toBeGreaterThanOrEqual(0);
	return css.slice(start, css.indexOf("}", start));
};

const px = (rule: string, property: string): number => {
	const match = new RegExp(`${property}:\\s*(\\d+)px;`).exec(rule);
	expect(match, property).not.toBeNull();
	return Number(match?.[1]);
};

describe("a stacked failed turn's card in a desktop window", () => {
	it("gives the actions a row of their own under the text, starting at the text's edge", () => {
		const actions = block(components, ".omp-message-error[data-stacked] > .omp-banner-actions");
		expect(actions).toMatch(/flex-basis:\s*100%;/);
		expect(actions).toMatch(/justify-content:\s*flex-start;/);
		// The banner's glyph (--sc-icon-md) and its gap-3 stand before the text.
		expect(actions).toMatch(/margin-inline-start:\s*calc\(var\(--sc-icon-md\) \+ var\(--sc-space-3\)\);/);
		expect(banner).toContain("omp-banner flex flex-wrap items-start gap-3");
	});

	it("leaves every other banner's actions beside its text", () => {
		expect(banner).toContain("omp-banner-actions ml-auto flex max-w-full flex-wrap items-center justify-end");
		expect(components).not.toMatch(/\n\.omp-message-error > \.omp-banner-actions \{/);
		expect(components).not.toMatch(/\n\.omp-banner-actions \{/);
	});

	it("keeps the phone's own start edge, which outweighs the desktop row", () => {
		expect(block(mobile, 'html[data-shell="phone"] .omp-message-error > .omp-banner-actions')).toMatch(
			/margin-inline-start:\s*calc\(var\(--sc-icon-md\) \+ var\(--sc-space-1-5\)\);/,
		);
	});
});

describe("the details disclosure's toggle under a finger", () => {
	const summary = block(mobile, 'html[data-input="touch"] [data-details-disclosure] > summary');

	it("carries its reach as its own margin and bounds the reach by it", () => {
		// A 25 px toggle reaches (44 - 25) / 2 = 9.5 px past each edge.
		const margin = px(summary, "margin-block");
		expect(margin).toBeGreaterThanOrEqual(10);
		expect(px(summary, "--hit-gap-y")).toBe(margin * 2);
	});

	it("adds no second gap over the body it opens, nor over the toggle in a failed turn's card", () => {
		expect(block(mobile, 'html[data-input="touch"] [data-details-disclosure] > summary + div')).toMatch(
			/margin-top:\s*0;/,
		);
		expect(block(mobile, 'html[data-input="touch"] .omp-message-error-detail')).toMatch(/margin-top:\s*0;/);
	});

	it("matches the component's markup: the summary, then the body container", () => {
		expect(disclosure).toContain('data-details-disclosure=""');
		expect(disclosure).toMatch(/<\/summary>\s*<div className="omp-details-body mt-1" data-details-body="">/);
	});

	it("keeps the desktop spacing: no rule moves the toggle outside touch", () => {
		expect(components).not.toContain("[data-details-disclosure]");
		expect(mobile.match(/\[data-details-disclosure\]/g)).toHaveLength(2);
	});
});
