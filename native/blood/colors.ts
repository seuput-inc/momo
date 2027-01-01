import {
	contrastRatio,
	deltaE,
	flatten,
	hexToRgb,
	hue,
	luminance,
	mix,
	rgbToHex,
	toLab,
	withAlpha,
} from "../../src/renderer/lib/theme-color";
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

	const channels = Array.from({ length: 256 }, (_, i) => ({ r: i, g: 255 - i, b: (i * 97) % 256 }));
	for (const r of [-10, 0, 0.49999999999999994, 0.5, 15.5, 127.5, 254.5, 255, 400]) {
		for (const g of [0.49, 0.5, 1, 16.5, 99.9, 255.5]) channels.push({ r, g, b: 255 - r - g });
	}
	compare("color_hex", channels, ({ r, g, b }) => rgbToHex([r, g, b]));

	const blends = palette.flatMap((a, i) =>
		[-0.2, 0, 0.01, 0.25, 0.5, 0.8, 1, 1.25].map(t => ({ a, b: wrapped[255 - i], t })),
	);
	for (const bad of invalid.slice(0, 12)) {
		blends.push({ a: bad, b: "#bad!", t: 1 }, { a: "#fff", b: bad, t: 0 });
	}
	compare("color_mix", blends, ({ a, b, t }) => outcome(() => mix(a, b, t)));

	const short = Array.from({ length: 4096 }, (_, i) => "#" + i.toString(16).padStart(3, "0"));
	compare("color_hue", [...short, ...wrapped, ...invalid.slice(0, 12)], hex => outcome(() => hue(hex)));

	const layers = palette.flatMap((base, i) =>
		["0", ".5", "0.01", "0.25", "0.7", "1.", "1.2"].map(alpha => ({
			color: `rgba(${i}, ${255 - i}, ${(i * 23) % 300}, ${alpha})`,
			base,
		})),
	);
	for (const color of [
		"#123",
		"#not-hex",
		"#FaCade",
		"red",
		"rgb(0, 1, 2)",
		"rgba(1,2,3,0.5)",
		"rgba(-1, 2, 3, 1)",
		"rgba(0, 1, 2, .)",
		"rgba(01, 2, 3, 1..2)",
		"rgba(1, 2, 3, 0.5)",
		"rgba(1, 2, 3, 0.5)\n",
		"rgba(1, 2, 3, 1e0)",
		"rgba(1, 2, 3, )",
		"rgba(1, 2, 3, ０)",
	]) {
		for (const base of ["#111", " #FfAA00 ", "bad"]) layers.push({ color, base });
	}
	compare("color_flatten", layers, ({ color, base }) => outcome(() => flatten(color, base)));
	const opacity = [...palette, ...wrapped, ...invalid].flatMap(hex =>
		[-0.1, 0, 1e-7, 0.125, 0.5, 1, 1.2].map(alpha => ({ hex, alpha: String(alpha) })),
	);
	compare("color_alpha", opacity, ({ hex, alpha }) => outcome(() => withAlpha(hex, Number(alpha))));
	const grey = Array.from({ length: 256 }, (_, i) => "#" + i.toString(16).padStart(2, "0").repeat(3));
	const swatches = [...short, ...grey, ...wrapped, ...invalid];
	const scaled = (n: number) => Math.round(n * 1e7);
	compare("color_luminance", swatches, hex => outcome(() => scaled(luminance(hex))));
	const pairs = swatches.flatMap((a, i) =>
		[a, "#000", "#fff", palette[i % palette.length], invalid[i % invalid.length]].map(b => ({ a, b })),
	);
	compare("color_contrast", pairs, ({ a, b }) => outcome(() => scaled(contrastRatio(a, b))));
	compare("color_lab", swatches, hex => outcome(() => toLab(hex).map(scaled)));
	compare("color_delta", pairs, ({ a, b }) => outcome(() => scaled(deltaE(a, b))));
}
