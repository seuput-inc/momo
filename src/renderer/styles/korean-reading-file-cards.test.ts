import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

// Design loop R19 (#128):
// 1. The Hangul reading rules are `:root:lang(ko)` selectors; the HTML entries ship `<html lang="en">`, so they only
//    match once the UI sets the page's language (i18n.tsx, pinned by lib/i18n-document-lang.test.tsx). A link's peek
//    card opens outside the transcript and takes the wrapping rule itself ("텍스트에 / 서" split mid-word).
// 2. On a 390 px phone a chat file card (prompt attachments, files a reply names) stayed 240 px wide although the cards
//    stack one per line: a long name kept 148 px beside the two touch buttons, with a blank strip beside the card.
const components = readFileSync(new URL("./components.css", import.meta.url), "utf8");
const mobile = readFileSync(new URL("./mobile.css", import.meta.url), "utf8");
const entries = ["../index.html", "../web.html", "../harness.html"].map(path =>
	readFileSync(new URL(path, import.meta.url), "utf8"),
);

const block = (css: string, selector: string): string => {
	const start = css.indexOf(`\n${selector} {`);
	expect(start, selector).toBeGreaterThanOrEqual(0);
	return css.slice(start, css.indexOf("}", start));
};

describe("Korean reading rules", () => {
	it("are keyed to the document language, which the entries start as English", () => {
		for (const html of entries) expect(html).toMatch(/<html lang="en"/);
		expect(components).toContain(":root:lang(ko) .omp-transcript-editorial .omp-assistant-turn .markdown-body,");
		expect(components).toContain(":root:lang(ko) .omp-transcript-editorial .markdown-body :is(th, td) {");
	});

	it("wrap a link peek card's Hangul at word boundaries while an overlong URL still breaks", () => {
		const peek = block(components, ":root:lang(ko) .omp-link-peek-card");
		expect(peek).toMatch(/word-break:\s*keep-all;/);
		expect(peek).toMatch(/overflow-wrap:\s*anywhere;/);
	});
});

describe("chat file cards on a phone and compact file chips", () => {
	const previewCards =
		'html[data-shell="phone"] :is(.omp-chat-media-list, .omp-prompt-files) > .omp-file-card[data-shape="card"]';

	it("scope full-width 5/2 framing to preview cards only, leaving non-preview files as auto-width inline chips", () => {
		expect(block(mobile, previewCards)).toMatch(/width:\s*100%;/);
		expect(block(mobile, `${previewCards} .omp-file-card-view`)).toMatch(/aspect-ratio:\s*5 \/ 2;/);
		expect(block(components, '.omp-file-card[data-shape="row"]')).toMatch(/width:\s*auto;/);
		expect(block(components, '.omp-file-card[data-shape="row"]')).toMatch(/overflow:\s*visible;/);
		expect(block(components, ".omp-file-card-name-stem")).toMatch(/text-overflow:\s*ellipsis;/);
		expect(block(components, ".omp-file-card-name-ext")).toMatch(/flex:\s*none;/);
	});

	it("leave the desktop preview card at its own width", () => {
		expect(block(components, ".omp-file-card")).toMatch(/width:\s*min\(15rem, 100%\);/);
	});
});
