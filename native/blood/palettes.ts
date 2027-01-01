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

	// Cross independently optional status, surface, and emphasis colors.
	const variants: ThemePalette[] = palettes.flatMap(p => [
		p,
		...Array.from({ length: 8 }, (_, mask) => ({
			...p,
			attention: mask & 1 ? p.accent : undefined,
			unread: mask & 2 ? p.success : undefined,
			working: mask & 4 ? p.info : undefined,
			queued: mask & 1 ? p.error : undefined,
			blocked: mask & 2 ? p.muted : undefined,
			modal: mask & 4 ? p.canvas : undefined,
			selected: mask & 2 ? p.rail : undefined,
			lineOpacity: mask & 1 ? ([0.08, 0.19] as const) : undefined,
			diffAddedBg: mask & 2 ? p.sidebar : undefined,
			diffRemovedBg: mask & 4 ? p.elevated : undefined,
			selection: mask & 1 ? p.text : undefined,
			link: mask & 2 ? p.accentBright : undefined,
			focusRing: mask & 4 ? p.warning : undefined,
			floating: mask & 1 ? 0 : undefined,
			ansiBright: mask & 2 ? p.ansi : undefined,
		})),
	]);
	compare(
		"palette_build",
		variants.map(p => ({ ...p, lineOpacity: p.lineOpacity?.map(String) })),
		(_, i) => {
			const theme = buildTheme(variants[i]);
			return { ...theme, origin: theme.origin ?? null };
		},
	);
}
