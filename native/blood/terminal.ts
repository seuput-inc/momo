import { clampFontScale, fontSizeFor } from "../../src/renderer/lib/terminal-keys";
import { cellWidth } from "../../src/renderer/lib/terminal-local-echo";
import type { Compare } from "./verify";

export function verifyTerminal(compare: Compare) {
	const cells = new Set(["", "a한", "한a", "e\u0301", "👨‍👩‍👧", "😀", "가", "힣"]);
	for (const boundary of [
		0x1100, 0x115f, 0x2e80, 0x303f, 0xa4cf, 0xac00, 0xd7a3, 0xf900, 0xfaff, 0xfe30, 0xfe6f, 0xff00, 0xff60, 0xffe0,
		0xffe6, 0x1f300, 0x1f9ff, 0x20000, 0x3fffd,
	]) {
		for (let i = -2; i <= 2; i++) cells.add(String.fromCodePoint(boundary + i));
	}
	for (let cp = 0; cp <= 0x10ffff; cp += 997) {
		if (cp < 0xd800 || cp > 0xdfff) cells.add(String.fromCodePoint(cp));
	}
	compare("cell_width", [...cells], cellWidth);

	const percentages = new Set<number | null>([null, -1000, 1000]);
	for (let n = 0; n <= 250; n++) {
		percentages.add(n);
		if (n % 10 === 5) {
			percentages.add(n - Number.EPSILON * n);
			percentages.add(n + Number.EPSILON * n);
		}
	}
	compare("terminal_font", [...percentages], raw => {
		const value = raw ?? Number.NaN;
		return { scale: clampFontScale(value), pixels: fontSizeFor(value) };
	});
}
