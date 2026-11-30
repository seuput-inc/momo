import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { FileChangePlaceholder, WritePlaceholder } from "./index";

/**
 * The window before the edit and write chunk arrives (tools/index.tsx): the other card tests preload it, so this one
 * pins what an opened row draws meanwhile. A 64 px bar there once grew to a 290 px diff and moved the next row 254 px.
 */
describe("FileChangePlaceholder", () => {
	const diff = [
		"@@ -1,1 +1,120 @@",
		"-ready: true,",
		...Array.from({ length: 120 }, (_, i) => `+  check${i}: true,`),
	].join("\n");

	it("reserves the diff's own shape: every line, the chat diff's font and wrapping, its height cap", () => {
		const html = renderToStaticMarkup(
			<FileChangePlaceholder args={{ path: "src/workspace.ts" }} result={{ content: [], details: { diff } }} />,
		);
		expect(html).toContain("data-file-change-placeholder");
		expect(html).toContain("max-h-72");
		expect(html).toContain("whitespace-pre-wrap");
		expect(html).toContain("text-sc-xs");
		expect(html.split("check").length - 1).toBe(120);
	});

	it("reserves a write's content when there is no diff yet", () => {
		const html = renderToStaticMarkup(
			<FileChangePlaceholder args={{ path: "a.ts", content: "one\ntwo\nthree" }} result={undefined} />,
		);
		expect(html).toContain("one\ntwo\nthree");
	});

	it("keeps a short bar when there is nothing to measure", () => {
		const html = renderToStaticMarkup(<FileChangePlaceholder args={{}} result={undefined} />);
		expect(html).toContain("h-16");
	});

	it("holds only a finished write's line, since its content starts folded, and a live write's content", () => {
		const args = { path: "a.ts", content: "one\ntwo\nthree" };
		expect(renderToStaticMarkup(<WritePlaceholder args={args} result={undefined} />)).not.toContain("one");
		expect(renderToStaticMarkup(<WritePlaceholder args={args} livePreview result={undefined} />)).toContain(
			"one\ntwo\nthree",
		);
	});
});
