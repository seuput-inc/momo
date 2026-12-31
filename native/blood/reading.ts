import { chromeLayout, chromeViewer } from "../../src/renderer/lib/chrome-layout";
import { continueList } from "../../src/renderer/lib/list-continue";
import { openFenceStart, renderableTail, segmentStreamingMarkdown } from "../../src/renderer/lib/streaming-markdown";
import type { Compare } from "./verify";

export function verifyReading(compare: Compare) {
	const windows = [];
	for (const platform of ["darwin", "win32", "other", "web"] as const) {
		for (const mode of [null, "phone", "tablet-portrait", "tablet-landscape"] as const) {
			for (const fullscreen of [false, true]) windows.push({ platform, mode, fullscreen });
		}
	}
	compare("chrome_layout", windows, ({ platform, mode, fullscreen }) => {
		const viewer = chromeViewer(platform, mode);
		return { viewer, ...chromeLayout(viewer, fullscreen) };
	});

	const tails = new Set<string>();
	for (const prefix of ["", "문서🧭\n", "x\n\n", "body\r\n"]) {
		for (const left of ["", " \t", "\u3000"]) {
			for (const token of [
				"",
				"-",
				"*",
				"+",
				"=",
				"#",
				">",
				"_",
				"~",
				"`",
				"|",
				"#-~|",
				"* *",
				"1",
				"2.",
				"3)",
				"4..",
				"000000000)",
				"1234567890",
				"７.",
				".",
				"## heading",
			]) {
				for (const right of ["", "\t ", "\n", "\r", "\u00a0"]) tails.add(prefix + left + token + right);
			}
		}
	}
	compare("render_tail", [...tails], renderableTail);

	const streams = new Set<string>(["", "~~~", "```a`", "~~~a`"]);
	for (const prefix of ["", "🧭 본문\r\n", "~~~\nx\n~~~\n"]) {
		for (const indent of ["", "   ", "    ", "\t"]) {
			for (const opener of ["```ts", "```x`", "````", "~~~a`", "~~~~"]) {
				for (const closer of ["```", " ````\r", "~~~", "~~~~\uFEFF", "~~~x", "    ~~~~"]) {
					for (const end of ["", "\n", "\n~~~\n🧭"]) {
						streams.add(`${prefix}${indent}${opener}\n🧭\n${closer}${end}`);
					}
				}
			}
		}
	}
	compare("stream_fences", [...streams], text => {
		const closed: { start: number; end: number }[] = [];
		const open = openFenceStart(text, (start, end) => closed.push({ start, end }));
		return { open, closed };
	});

	const documents = new Set(streams);
	for (const first of ["🧭", "- one", "1. one", "  2) two", "\t* row", "    - x", "123456789. a", "1234567890. b"]) {
		for (const gap of ["\n", "\n\n", "\n\t\n\n", "\r\n\uFEFF\r\n"]) {
			for (const next of [
				"2.",
				"2. row",
				"+",
				"한글",
				"\tkeep",
				"  next",
				"   next",
				"~~~\n\n~~~",
				"$$\n\n$$",
				"$\n\n$",
				"$$",
				"\\[x\\]",
				"\\[x\\\\]",
				"\\[x\\\\\\]",
				"  ```ts\n$$\n```",
			]) {
				for (const suffix of ["", "\n", "\n\ntail"]) documents.add(first + gap + next + suffix);
			}
		}
	}
	for (const sample of ["🧭\n\n- a\n\n  \\[x\n\\]\n\nnext", "\n$$\n~~~\n$$\n\n```ts\n\n```\n"]) {
		let prefix = "";
		for (const char of sample) documents.add((prefix += char));
	}
	compare("stream_blocks", [...documents], segmentStreamingMarkdown);

	const edits = [];
	for (const prefix of ["", "🧭\n", "~~~md\n", "```x`\n", "~~~\ncode\n~~~\n"]) {
		for (const marker of ["- ", "\t*\t", "  +  ", "09) ", "999999999. ", "1234567890) ", "-x ", "１. "]) {
			for (const body of ["", "a🧭b", "[ ]", "[X]\t글", "[x] ", "[x]no", "[z] a", "\u3000", "[]", "🧭"]) {
				const line = prefix + marker + body;
				const text = line + "\nnext";
				const first = prefix.length + marker.length;
				for (const start of new Set([-1, prefix.length, first - 1, first, line.length - 1, line.length])) {
					for (const end of new Set([start, line.length, line.length + 1])) edits.push({ text, start, end });
				}
				edits.push(
					{ text: line, start: first, end: first - 1 },
					{ text: line, start: first, end: line.length + 1 },
				);
			}
		}
	}
	compare("list_edit", edits, ({ text, start, end }) => continueList(text, start, end));
}
