import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

// Design loop R16 (#123):
// 1. Inside a quote or a GitHub alert the transcript's paragraph rule (`.omp-transcript-editorial .markdown-body
//    :is(p, .omp-md-p)`, 0,3,0) outweighed `.markdown-body > :first-child`, so the first and last block kept their
//    0.75em margin: the rule ran 11 px above the first line, and 9 px or 11 px below the last one depending on
//    whether it was a list or a paragraph. An alert's label sat a whole paragraph gap over its body, not its 0.3em.
// 2. On a 390 px phone a failed turn's card took the one-line banner's 4 px / 8 px padding and 6 px gap: its actions
//    floated right under the details, and a 24 px action's 44 px reach ran 4 px into the block above and 6 px past
//    the card's bottom edge.
const components = readFileSync(new URL("./components.css", import.meta.url), "utf8");
const mobile = readFileSync(new URL("./mobile.css", import.meta.url), "utf8");

const block = (css: string, selector: string): string => {
	const start = css.indexOf(`\n${selector} {`);
	expect(start, selector).toBeGreaterThanOrEqual(0);
	return css.slice(start, css.indexOf("}", start));
};

/** The rule whose selector list contains `selector` (a list starts on its own line and ends at the `{`). */
const ruleWith = (css: string, selector: string): string => {
	const at = css.indexOf(`\n${selector}`);
	expect(at, selector).toBeGreaterThanOrEqual(0);
	return css.slice(at, css.indexOf("}", at));
};

const QUOTE = ":is(.markdown-body, .omp-transcript-editorial .markdown-body) blockquote";

describe("quote and alert inner margins", () => {
	it("weighs the reset as much as the transcript's paragraph rule, so it applies inside a reply", () => {
		// `:is()` takes its heaviest argument's weight (0,2,0): with `blockquote` and `:first-child` the reset is
		// (0,3,1), over the transcript paragraph's (0,3,0), in a reply and in every other markdown surface alike.
		expect(components).toContain(".omp-transcript-editorial .markdown-body :is(p, .omp-md-p) {");
		expect(ruleWith(components, `${QUOTE} > :first-child,`)).toMatch(/margin-top:\s*0;/);
		expect(ruleWith(components, `${QUOTE} > :last-child,`)).toMatch(/margin-bottom:\s*0;/);
	});

	it("drops the margin of a last list's last item, which otherwise pushes the rule past the text", () => {
		expect(ruleWith(components, `${QUOTE} > :last-child,`)).toContain(
			`${QUOTE} > :is(ul, ol):last-child > li:last-child {`,
		);
	});

	it("keeps an alert's label 0.3em over its body with no paragraph gap stacked on it", () => {
		expect(ruleWith(components, `${QUOTE} > :first-child,`)).toContain(`${QUOTE} > .omp-md-alert-title + * {`);
		expect(block(components, `${QUOTE} > .omp-md-alert-title:not(:last-child)`)).toMatch(/margin-bottom:\s*0\.3em;/);
	});

	it("keeps the quote's own rule, padding and the five alert colours", () => {
		expect(block(components, ".omp-transcript-editorial .markdown-body blockquote")).toMatch(
			/padding:\s*0\.1em 0 0\.1em 1em;/,
		);
		for (const kind of ["note", "tip", "important", "warning", "caution"])
			expect(components).toContain(`.omp-md-alert[data-alert="${kind}"] {`);
	});
});

describe("a failed turn's card on a phone", () => {
	it("gives the stacked card room for its actions' reach", () => {
		const card = block(mobile, 'html[data-shell="phone"] .omp-message-error');
		expect(card).toMatch(/padding:\s*var\(--sc-space-3\);/);
		expect(card).toMatch(/row-gap:\s*var\(--sc-space-3\);/);
	});

	it("starts the actions at the text's edge and bounds their hit areas by their gaps", () => {
		const actions = block(mobile, 'html[data-shell="phone"] .omp-message-error > .omp-banner-actions');
		expect(actions).toMatch(/flex-basis:\s*100%;/);
		expect(actions).toMatch(/justify-content:\s*flex-start;/);
		expect(actions).toMatch(/margin-inline-start:\s*calc\(var\(--sc-icon-md\) \+ var\(--sc-space-1-5\)\);/);
		expect(actions).toMatch(/column-gap:\s*var\(--sc-space-2\);/);
		expect(actions).toMatch(/--hit-gap-x:\s*var\(--sc-space-2\);/);
		// A wrapped second row sits 20 px down: a 24 px action's 10 px reach meets the next row's halfway.
		expect(actions).toMatch(/row-gap:\s*var\(--sc-space-5\);/);
		expect(actions).toMatch(/--hit-gap-y:\s*var\(--sc-space-5\);/);
	});

	it("keeps the copy button's 44 px touch reach inside the full-width raw text block", () => {
		const pre = block(mobile, 'html[data-input="touch"] .omp-details-pre--with-aside');
		expect(pre).toMatch(/min-block-size:\s*var\(--sc-touch-target\);/);
		expect(pre).toMatch(/padding-inline-end:\s*calc\(var\(--sc-touch-target\) \+ var\(--sc-space-0-5\)\);/);
		const aside = block(mobile, 'html[data-input="touch"] .omp-details-aside');
		expect(aside).toMatch(/top:\s*var\(--sc-space-1-5\);/);
		expect(aside).toMatch(/inset-inline-end:\s*var\(--sc-space-1-5\);/);
	});

	it("draws the countdown pill as a rounded box that stays tidy when it wraps", () => {
		const pill = block(components, ".omp-error-meta-pill");
		expect(pill).toMatch(/border-radius:\s*var\(--sc-radius-lg\);/);
		expect(pill).not.toMatch(/--sc-radius-full/);
	});
});
