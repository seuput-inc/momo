import {
	applyModifiers,
	clampFontScale,
	controlCharacter,
	fontSizeFor,
	isSingleKey,
	keysByUse,
	optionWordMotion,
	TERMINAL_KEYS,
	zoomKey,
} from "../../src/renderer/lib/terminal-keys";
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

	const counts: (number | null)[][] = [TERMINAL_KEYS.map(() => null), TERMINAL_KEYS.map(() => 1)];
	for (let i = 0; i < TERMINAL_KEYS.length; i++) {
		counts.push(TERMINAL_KEYS.map((_, j) => (j === i ? 1 : null)));
		for (const modulus of [2, 3, 5, 7, 11]) {
			counts.push(TERMINAL_KEYS.map((_, j) => ((i + j) % TERMINAL_KEYS.length) % modulus));
		}
	}
	compare("key_rank", counts, uses => {
		const recorded: Record<string, number> = {};
		uses.forEach((count, i) => {
			if (count !== null) recorded[TERMINAL_KEYS[i].id] = count;
		});
		return keysByUse(recorded).map(key => TERMINAL_KEYS.indexOf(key));
	});

	const shortcuts = [];
	for (const key of ["=", "+", "-", "_", "0", "1", "∫", "ƒ", "∂", "b", "f", "d", "Enter", "한"]) {
		for (const code of ["", "KeyB", "KeyF", "KeyD", "Digit0"]) {
			for (const mac of [false, true])
				for (let mask = 0; mask < 16; mask++) {
					shortcuts.push({
						key,
						code,
						mac,
						metaKey: Boolean(mask & 1),
						ctrlKey: Boolean(mask & 2),
						altKey: Boolean(mask & 4),
						shiftKey: Boolean(mask & 8),
					});
				}
		}
	}
	compare("terminal_shortcut", shortcuts, event => ({
		motion: optionWordMotion(event),
		zoom: zoomKey(event, event.mac),
	}));

	const chunks = new Set([
		"",
		"ab",
		"한",
		"😀",
		"e\u0301",
		"\x1b[ ",
		"\x1b[Z",
		"\x1b[5~",
		"\x1b[6~",
		"\x1b[7~",
		"\x1b[A\n",
	]);
	for (const { data } of TERMINAL_KEYS) if (data !== undefined) chunks.add(data);
	for (let code = 0; code < 128; code++) {
		const ch = String.fromCharCode(code);
		chunks.add(ch);
		chunks.add("\x1b[" + ch);
	}
	// Include every non-ASCII BMP scalar whose uppercase starts with a Ctrl target.
	for (let code = 128; code <= 0xffff; code++) {
		const ch = String.fromCharCode(code);
		if (controlCharacter(ch) !== null) chunks.add(ch);
	}
	const modified = [];
	for (const data of chunks)
		for (const ctrl of [false, true]) for (const alt of [false, true]) modified.push({ data, ctrl, alt });
	compare("terminal_mods", modified, event => ({
		control: controlCharacter(event.data),
		single: isSingleKey(event.data),
		output: applyModifiers(event.data, event),
	}));
}
