import { describe, expect, it } from "vitest";
import {
	fitPalette,
	parseGhosttyConfig,
	readGhostty,
	readKitty,
	readTerminalFile,
	readWarpTheme,
	sourceOf,
} from "./terminal-import";
import { contrastRatio, mix } from "./theme-color";

const ok = (result: ReturnType<typeof readTerminalFile>) => {
	if (!result.ok) throw new Error(`not read: ${result.reason}`);
	return result.value;
};

describe("Ghostty", () => {
	it("keeps a # inside a value and skips only whole-line comments (Orca's parser test)", () => {
		expect(
			parseGhosttyConfig(
				[
					"# whole-line comment",
					"  # indented whole-line comment",
					"theme = /tmp/themes/my # dark theme",
					"font-size = 14",
					"background = #1a1b26",
				].join("\n"),
			),
		).toEqual([
			["theme", "/tmp/themes/my # dark theme"],
			["font-size", "14"],
			["background", "#1a1b26"],
		]);
	});

	it("takes the size, the colors and the palette, and names the rest", () => {
		const value = ok(
			readGhostty(
				[
					"# comment = not a setting",
					"font-family = JetBrains Mono",
					"font-size = 18",
					"cursor-style = bar",
					"background = 1a1b26",
					'foreground = "#c0caf5"',
					"palette = 1=#f7768e",
					"palette = 0x0c=#7aa2f7",
					"palette = 200=#ffffff",
					"keybind = ctrl+a=select_all",
				].join("\n"),
				"/Users/me/.config/ghostty/config",
			),
		);
		expect(value.source).toBe("ghostty");
		expect(value.fontScale).toBe(150);
		expect(value.palette).toMatchObject({
			name: "config",
			background: "#1a1b26",
			foreground: "#c0caf5",
			ansi: { red: "#f7768e", brightBlue: "#7aa2f7" },
		});
		expect(value.unsupported).toEqual(["font-family", "cursor-style", "palette 200", "keybind"]);
	});

	it("takes no colors without both a background and a text color, and says so", () => {
		const value = ok(readGhostty("palette = 1=#ff0000\nfont-size = 12", "config"));
		expect(value.palette).toBeUndefined();
		expect(value.colorsIncomplete).toBe(true);
		expect(value.fontScale).toBe(100);
	});

	it("holds a size past 50–200 % to the nearest end and keeps the size it could not", () => {
		const value = ok(readGhostty("font-size = 40", "config"));
		expect(value).toMatchObject({ fontScale: 200, fontSizeClamped: 40 });
	});
});

describe("Kitty", () => {
	it("joins continued lines, takes font_size and colorN, and does not follow includes", () => {
		const value = ok(
			readKitty(
				[
					"# BEGIN_KITTY_THEME",
					"include current-theme.conf",
					"font_family      Fira Code",
					"font_size 15.0",
					"background #282c34",
					"foreground",
					"\\ #abb2bf",
					"color9 #e06c75",
					"color16 #ffffff",
					"cursor_shape beam",
				].join("\n"),
				"kitty.conf",
			),
		);
		expect(value.source).toBe("kitty");
		expect(value.fontScale).toBe(130);
		expect(value.palette).toMatchObject({
			background: "#282c34",
			foreground: "#abb2bf",
			ansi: { brightRed: "#e06c75" },
		});
		expect(value.unsupported).toEqual(["include", "font_family", "color16", "cursor_shape"]);
	});
});

describe("Warp theme", () => {
	const theme = [
		"name: Night Owl",
		"accent: '#7e57c2'",
		"background: '#011627'",
		"foreground: '#d6deeb'",
		"details: darker",
		"background_image:",
		"  path: owl.png",
		"terminal_colors:",
		"  normal:",
		"    black: '#011627'",
		"    red: '#ef5350'",
		"    blue: '#82aaff'",
		"  bright:",
		"    black: '#575656'",
		"    white: '#ffffff'",
	].join("\n");

	it("reads the ANSI rows and the accent as the cursor, and names a background image", () => {
		const value = ok(readTerminalFile(theme, "night_owl.yaml"));
		expect(value.source).toBe("warp");
		expect(value.palette?.name).toBe("Night Owl");
		expect(value.palette?.ansi).toMatchObject({ red: "#ef5350", blue: "#82aaff", brightWhite: "#ffffff" });
		expect(value.unsupported).toEqual(["background_image"]);
	});

	it("lifts a color under the floor by the smallest step toward the text and names it", () => {
		const value = ok(readTerminalFile(theme, "night_owl.yaml"));
		const background = "#011627";
		const black = value.adjusted.find(change => change.role === "black");
		expect(black?.from).toBe("#011627");
		expect(contrastRatio(black?.to ?? "", background)).toBeGreaterThanOrEqual(3);
		// One step less does not pass: the move is the smallest.
		const steps = [...Array(101).keys()].find(step => mix("#011627", "#d6deeb", step / 100) === black?.to) ?? 0;
		expect(contrastRatio(mix("#011627", "#d6deeb", (steps - 1) / 100), background)).toBeLessThan(3);
		// A color that already passed stays.
		expect(value.palette?.ansi.red).toBe("#ef5350");
	});

	it("refuses a file that is not YAML or has no background and text", () => {
		expect(readWarpTheme("a: [", "x.yaml")).toEqual({ ok: false, reason: "invalidYaml" });
		expect(readWarpTheme("- one", "x.yaml")).toEqual({ ok: false, reason: "notTheme" });
		expect(readWarpTheme("background: '#000000'", "x.yaml")).toEqual({ ok: false, reason: "noColors" });
		expect(readWarpTheme("a: &a [*a, *a]\nb: *a", "x.yaml").ok).toBe(false);
	});
});

describe("the contrast floor", () => {
	it("holds the text to 4.5:1, moving it toward black on a light background", () => {
		const { palette, adjusted } = fitPalette({ name: "x", background: "#ffffff", foreground: "#bbbbbb", ansi: {} });
		expect(contrastRatio(palette.foreground, "#ffffff")).toBeGreaterThanOrEqual(4.5);
		expect(adjusted).toEqual([{ role: "foreground", from: "#bbbbbb", to: palette.foreground }]);
	});
});

it("tells the files apart by name, then by their lines", () => {
	expect(sourceOf("", "theme.yml")).toBe("warp");
	expect(sourceOf("", "kitty.conf")).toBe("kitty");
	expect(sourceOf("background = #000", "config")).toBe("ghostty");
	expect(sourceOf("background #000", "config")).toBe("kitty");
});
