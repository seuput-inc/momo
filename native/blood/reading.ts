import { chromeLayout, chromeViewer } from "../../src/renderer/lib/chrome-layout";
import { openFenceStart, renderableTail } from "../../src/renderer/lib/streaming-markdown";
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
}
