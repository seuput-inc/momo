import { escapeNoteBody, formatFileNote, noteLabel, quoteExcerpt } from "../../src/renderer/lib/review-notes";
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
}
