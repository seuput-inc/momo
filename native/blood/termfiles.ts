import { TERMINAL_ANSI_KEYS, withPalette } from "../../src/renderer/lib/terminal-appearance";
import { normalizeHex, parseGhosttyConfig, parseKittyConfig, sourceOf } from "../../src/renderer/lib/terminal-import";
import type { Compare } from "./verify";
export function verifyTermfiles(compare: Compare) {
	const digits = "0123456789aBcDeF";
	const colors = Array.from({ length: 4096 }, (_, i) => digits[i >> 8] + digits[(i >> 4) & 15] + digits[i & 15]);
	const samples = [
		"",
		"ab",
		"abcd",
		"12345",
		"1234567",
		"12345678",
		"000000",
		"Aa01F9",
		"a b",
		"가",
		"g12",
		"fff",
		"ab🚀",
	];
	compare(
		"config_hex",
		[...colors, ...samples.flatMap(v => [v, "#" + v, "##" + v, "　#" + v + "\r", " # " + v])],
		normalizeHex,
	);
	const keys = ["", " #ignore", "color0", "font_size", "a-b", "9", "-", "한글", "a.b", "a b", "_"];
	const values = ["", "#AbC", "a=b", "''", '"a=b"', "'a\"", "한 글", '"a\rb"', "'a\u2028b'", "　x　"];
	const configs = keys.flatMap(key =>
		values.flatMap(value =>
			["=", " = ", " ", "\t"].map(sep => "# demo\r\n　" + key + sep + value + "\r\n  \\more\ncolor0=1\ncolor0=2"),
		),
	);
	compare("config_ghostty", configs, text => parseGhosttyConfig(text).map(([key, value]) => ({ key, value })));
	const kitty = [
		...configs,
		...values.flatMap(value =>
			["\\first\n", "#ignored\n", "color1 ", "font_size 1  \r\n", "x　\n"].map(
				prefix => prefix + "\\ " + value + "\n　\\end",
			),
		),
	];
	compare("config_kitty", kitty, text => parseKittyConfig(text).map(([key, value]) => ({ key, value })));
	const names = [
		"",
		"demo",
		"ghostty",
		"Ghostty.CONF",
		"ghostty.YAML",
		"file.yml",
		"a.Conf",
		"x.yml.txt",
		"myGHOSTTY.cfg",
		"한글",
	];
	const probes = [
		"",
		"# a=b",
		" # x = 1\nfont 12",
		...keys.flatMap(k => ["=", "　= ", " : ", "\t"].map(sep => " # comment\r\n　" + k + sep + "x")),
	];
	compare(
		"config_source",
		names.flatMap(name => probes.map(content => ({ name, content }))),
		({ name, content }) => sourceOf(content, name),
	);
	const masks = [0, 65535, 0xaaaa, 0x5555, ...TERMINAL_ANSI_KEYS.map((_, i) => 1 << i)];
	const base = {
		background: "#000000",
		foreground: "#ffffff",
		cursor: "#111111",
		cursorAccent: "#222222",
		selectionBackground: "#334455",
	};
	const themes = masks.map(mask => ({
		...base,
		ansi: TERMINAL_ANSI_KEYS.map((_, i) => (mask & (1 << i) ? "#11223" + i.toString(16) : null)),
	}));
	const palettes = [
		null,
		...masks.flatMap(mask =>
			[undefined, "#123456"].map(cursor => ({
				background: "#101010",
				foreground: "#fafafa",
				cursor,
				ansi: TERMINAL_ANSI_KEYS.map((_, i) => (mask & (1 << i) ? "#77889" + i.toString(16) : null)),
			})),
		),
	];
	const ansi = (slots: (string | null)[]) =>
		Object.fromEntries(slots.flatMap((color, i) => (color ? [[TERMINAL_ANSI_KEYS[i], color]] : [])));
	compare(
		"config_palette",
		themes.flatMap(theme => palettes.map(palette => ({ theme, palette }))),
		({ theme, palette }) => {
			const result = withPalette(
				{ ...base, ...ansi(theme.ansi) },
				palette && { ...palette, name: "demo", ansi: ansi(palette.ansi) },
			);
			return {
				background: result.background,
				foreground: result.foreground,
				cursor: result.cursor,
				cursorAccent: result.cursorAccent,
				selectionBackground: result.selectionBackground,
				ansi: TERMINAL_ANSI_KEYS.map(key => result[key] ?? null),
			};
		},
	);
}
