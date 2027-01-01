import { ansiRow, type ThemePalette } from "../../src/renderer/lib/theme-builder";
import * as presets from "../../src/renderer/lib/theme-palettes";
import type { Compare } from "./verify";

export function verifyPalettes(compare: Compare) {
	const palettes: ThemePalette[] = Object.values(presets);
	const grays = Array.from({ length: 256 }, (_, i) => "#" + i.toString(16).padStart(2, "0").repeat(3));
	const terminals = palettes.flatMap(({ ansi, ansiBright, text }) => [
		{ ansi, ansiBright, text },
		...["#000", "#fff", "#FaC", ...grays].map(ink => ({ ansi, text: ink })),
	]);
	compare("palette_ansi", terminals, ansiRow);
}
