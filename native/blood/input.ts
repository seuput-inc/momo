import { normalizeQuery } from "../../src/renderer/lib/command-search";
import { keyboardInset, layoutKeyboardOpen } from "../../src/renderer/lib/keyboard-inset";
import { insideCodeFence } from "../../src/renderer/lib/list-continue";
import { listboxTarget } from "../../src/renderer/lib/listbox-nav";
import type { Compare } from "./verify";

export function verifyInput(compare: Compare) {
	const queries = new Set<string>();
	for (const left of ["", " ", "\uFEFF", "\t\n"]) {
		for (const prefix of ["", "/", "///", "/ /", "\\"]) {
			for (const gap of ["", "  ", "\t\n", "\u00a0\u3000", "\u200b", "\u2028"]) {
				for (const word of ["", "run", "이동 / 문서", "🧭-a", "/test/"])
					queries.add(left + prefix + gap + word + gap);
			}
		}
	}
	compare("query_clean", [...queries], normalizeQuery);

	const moves = [0, 1, 2, 4, 5, 6, 11, 32].flatMap(count =>
		Array.from({ length: Math.max(count, 1) }, (_, index) =>
			["ArrowUp", "ArrowDown", "PageUp", "PageDown", "Home", "End", "Enter", "ArrowLeft"].flatMap(key =>
				[true, false].map(wrap => ({ key, index, count, wrap })),
			),
		).flat(),
	);
	compare("list_target", moves, ({ key, index, count, wrap }) => listboxTarget(key, index, count, { wrap }));

	const screens = [];
	for (const inner of [320, 844]) {
		for (const height of [inner, inner - 100.5, inner / 2, inner / 4]) {
			for (const offset of [-1, 0, 20.25, 120]) {
				for (const scale of [1, 1.01, 1.0101, 1.5, 2]) {
					for (const loss of [-1, 0, 79.5, 80, 250]) {
						for (const focused of [true, false])
							screens.push({ height, offset, scale, inner, baseline: inner + loss, focused });
					}
				}
			}
		}
	}
	compare("keyboard_room", screens, ({ height, offset, scale, inner, baseline, focused }) => ({
		inset: keyboardInset({ height, offsetTop: offset, scale }, inner),
		open: layoutKeyboardOpen(baseline, inner, focused),
	}));

	const fences = [];
	for (const indent of ["", "  ", "   ", "    ", "\t"]) {
		for (const opener of ["``", "```ts", "````", "~~~", "~~~~text"]) {
			for (const closer of ["", "```", "````\r", "  ```x", "~~~", "~~~~\u3000", "    ~~~~"]) {
				const lines = ["🧭 문서", indent + opener, "- item", closer, "tail"];
				const text = lines.join("\n");
				let start = 0;
				for (const line of lines) {
					fences.push({ text, start });
					start += line.length + 1;
				}
			}
		}
	}
	compare("code_fence", fences, ({ text, start }) => insideCodeFence(text, start));
}
