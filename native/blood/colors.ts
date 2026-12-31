import { hexToRgb } from "../../src/renderer/lib/theme-color";
import type { Compare } from "./verify";

function outcome<T>(compute: () => T) {
	try {
		return { value: compute(), error: null };
	} catch (error) {
		if (!(error instanceof Error)) throw error;
		return { value: null, error: error.message };
	}
}

export function verifyColors(compare: Compare) {
	const palette = Array.from({ length: 256 }, (_, i) => {
		const hex = ((i * 76543) % 0x1000000).toString(16).padStart(6, "0");
		return "#" + (i % 3 === 0 ? hex.slice(0, 3) : i % 2 ? hex.toUpperCase() : hex);
	});
	const wrapped = palette.map(hex => "\uFEFF\t" + hex + "\u3000");
	const invalid = [
		"",
		"fff",
		"#",
		"##ff",
		"#한",
		"#12345é",
		"#abcdef00",
		"#ab c",
		"#123\n4",
		...palette.map(hex => hex.slice(0, -1) + "g"),
	];
	compare("color_parse", [...palette, ...wrapped, ...invalid], hex =>
		outcome(() => {
			const [r, g, b] = hexToRgb(hex);
			return { r, g, b };
		}),
	);
}
