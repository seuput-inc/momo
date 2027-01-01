import {
	escapeNoteBody,
	formatFileNote,
	noteLabel,
	previewPageLines,
	quoteExcerpt,
} from "../../src/renderer/lib/review-notes";
import type { Compare } from "./verify";

export function verifyNotes(compare: Compare) {
	const tokens = ["", "plain", "한글🚀", "\\", '"', "\n", "\r", "\r\n", '\\"', "\t", "> ", "　"];
	const bodies = tokens.flatMap(a => tokens.flatMap(b => tokens.map(c => a + b + c)));
	compare("note_escape", bodies, escapeNoteBody);
	const excerpts = ["\r\n", "\n", "\r"].flatMap(sep =>
		Array.from({ length: 18 }, (_, n) =>
			tokens.map(t => "　" + Array.from({ length: n }, (_, i) => (i % 3 === 1 ? "" : i + t)).join(sep) + "\t"),
		).flat(),
	);
	compare("note_quote", excerpts, quoteExcerpt);
	const files: Parameters<typeof formatFileNote>[0][] = [];
	for (const path of ["docs/a.md", "한 글/🚀.ts", "C:\\demo\\a.ts"])
		for (const lines of [null, { start: 1, end: 1 }, { start: 2, end: 24 }, { start: 999, end: 1000 }]) {
			files.push({ kind: "diff", path, lines });
			for (const markdown of [true, false])
				for (const excerpt of ["", " \t", "a\r\nb", "1\n2\n3\n4\n5\n6\n7\n8\n9"])
					files.push({ kind: "text", path, lines, markdown, excerpt });
		}
	compare(
		"note_file",
		files.flatMap(anchor => tokens.map(body => ({ anchor, body }))),
		({ anchor, body }) => formatFileNote(anchor, body),
	);
	const translate = (key: string, params?: Record<string, string | number>) =>
		params ? key + "|" + Object.values(params).join("|") : key;
	const anchors: Parameters<typeof noteLabel>[1][] = [...files];
	const url = "https://example.test/page";
	for (const title of tokens)
		for (const n of [1, 2, 10, 500])
			for (const pick of ["element", "region"] as const)
				anchors.push({ kind: "preview", page: url, url, title, n, pick, elements: [] });
	compare("note_label", anchors, anchor => noteLabel(translate, anchor));
	const pages = Array.from({ length: 192 }, (_, seed) => {
		const notes = Array.from({ length: seed % 5 }, (_, i) => {
			const n = [4, 1, 3, 2][i];
			const pick: "region" | "element" = seed & (1 << i) ? "region" : "element";
			const elements = Array.from({ length: (seed + i) % 3 }, (_, j) => ({
				tag: "button",
				selector: "#demo" + j,
				text: j ? "second" : seed % 2 ? "열기" : "",
			}));
			return {
				anchor: { n, pick, elements, image: (seed + i) % 4 ? "mock" + n : undefined },
				body: tokens[(seed + i) % tokens.length],
			};
		});
		return { page: { title: seed % 2 ? "" : "예시", url }, notes, prior: seed % 3 };
	});
	compare("note_preview", pages, ({ page, notes, prior }) => {
		const images: Parameters<typeof previewPageLines>[3] = Array.from({ length: prior }, () => ({
			type: "image",
			mimeType: "image/png",
			data: "prior",
		}));
		const lines = previewPageLines(translate, page, notes, images);
		return { lines, images: images.map(image => image.data) };
	});
}
