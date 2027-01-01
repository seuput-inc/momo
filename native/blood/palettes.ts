import { ansiRow, buildTheme, type ThemePalette } from "../../src/renderer/lib/theme-builder";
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

	const opacities = [0, 1e-7, 0.06, 0.08, 0.13, 0.14, 0.5, 1];
	const lines = (["dark", "light"] as const).flatMap(scheme =>
		[undefined, ...opacities.flatMap(a => opacities.map(b => [a, b] as const))].flatMap(lineOpacity =>
			[undefined, "#abc", "transparent", "rgba(1, 2, 3, 0.4)"].map(selected => ({ scheme, lineOpacity, selected })),
		),
	);
	compare(
		"palette_lines",
		lines.map(({ lineOpacity, ...rest }) => ({ ...rest, lineOpacity: lineOpacity?.map(String) })),
		(_, i) => {
			const { tokens: t } = buildTheme({ ...presets.momoLight, ...lines[i] });
			return { line: t["--sc-line"], strong: t["--sc-line-strong"], selected: t["--sc-selected"] };
		},
	);

	const overrides = [undefined, "transparent", "#aBc", "rgba(12, 34, 56, 0.25)"];
	const backgrounds = palettes.flatMap(({ scheme, success, error, accent }) =>
		overrides.flatMap(diffAddedBg =>
			overrides.flatMap(diffRemovedBg =>
				overrides.map(selection => ({
					scheme,
					success,
					error,
					accent,
					diffAddedBg,
					diffRemovedBg,
					selection,
				})),
			),
		),
	);
	compare("palette_washes", backgrounds, p => {
		const { tokens: t } = buildTheme({ ...presets.momoLight, ...p });
		return {
			added: t["--sc-diff-added-bg"],
			removed: t["--sc-diff-removed-bg"],
			toolError: t["--sc-tool-error-bg"],
			selection: t["--sc-selection"],
		};
	});

	const shadows = (["light", "dark"] as const).flatMap(scheme =>
		Array.from({ length: 256 }, (_, i) => ({ scheme, shadow: [i, 255 - i, (i * 97) % 256].join(", ") })),
	);
	compare("palette_shadows", shadows, p => {
		const { tokens: t } = buildTheme({ ...presets.momoLight, ...p });
		return {
			highlight: t["--sc-highlight"],
			small: t["--sc-shadow-sm"],
			medium: t["--sc-shadow-md"],
			large: t["--sc-shadow-lg"],
		};
	});
}
