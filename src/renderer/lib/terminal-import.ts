/**
 * Another terminal's settings as the Terminal panel's (unit 12, Orca's C01 and X02: `src/main/ghostty/parser.ts`,
 * `src/main/kitty/parser.ts` and `mapper.ts`, `src/main/warp-themes/parser.ts`, MIT, adapted). A Ghostty config, a
 * Kitty config or a Warp theme (YAML) gives the text size and the colors the panel has; everything else in the file
 * is named as not imported, never silently dropped. Momo's terminal has one font face and one cursor (FT20), so a
 * font family or a cursor shape is among those.
 *
 * The colors keep Momo's floor (X03): the text at least 4.5:1 against the background, each ANSI color and the cursor
 * at least 3:1, a color that falls short mixed toward the text by the smallest 0.01 step that passes, and the import
 * names every color it moved.
 */
import { parseDocument } from "yaml";
import { TERMINAL_ANSI_KEYS, type TerminalAnsiKey, type TerminalPalette } from "./terminal-appearance";
import { clampFontScale, TERMINAL_BASE_FONT_PX } from "./terminal-keys";
import { contrastRatio, luminance, mix } from "./theme-color";
import { AA_TEXT, UI_BOUNDARY } from "./theme-contrast";

export type TerminalImportSource = "ghostty" | "kitty" | "warp";

/** A color the floor moved: `role` is "foreground", "cursor" or an ANSI key. */
export interface AdjustedColor {
	role: "foreground" | "cursor" | TerminalAnsiKey;
	from: string;
	to: string;
}

export interface TerminalImport {
	source: TerminalImportSource;
	/** The text size the file sets, as the panel's scale (50–200 %). */
	fontScale?: number;
	/** The size in the file when the scale could not hold it (past 50–200 %). */
	fontSizeClamped?: number;
	palette?: TerminalPalette;
	/** The file sets colors but not both a background and a text color, so none of them was taken. */
	colorsIncomplete?: boolean;
	adjusted: AdjustedColor[];
	/** Settings in the file the panel has no place for, by their name there. */
	unsupported: string[];
}

export type TerminalImportResult = { ok: true; value: TerminalImport } | { ok: false; reason: TerminalImportFailure };

export type TerminalImportFailure = "empty" | "invalidYaml" | "notTheme" | "noColors";

/** `#rgb`, `#rrggbb` or the same without `#` (Ghostty and Kitty take both), as `#rrggbb`. */
export function normalizeHex(value: unknown): string | null {
	if (typeof value !== "string") return null;
	const raw = value.trim().replace(/^#/, "").toLowerCase();
	if (/^[0-9a-f]{6}$/.test(raw)) return `#${raw}`;
	if (/^[0-9a-f]{3}$/.test(raw)) return `#${[...raw].map(c => c + c).join("")}`;
	return null;
}

/** The smallest 0.01 step of `color` toward `toward` that reaches `floor` against `background`. */
function lift(color: string, toward: string, background: string, floor: number): string {
	for (let step = 0; step <= 100; step++) {
		const candidate = step === 0 ? color : mix(color, toward, step / 100);
		if (contrastRatio(candidate, background) >= floor) return candidate;
	}
	return toward;
}

/** `palette` held to the floor, and what moved. */
export function fitPalette(palette: TerminalPalette): { palette: TerminalPalette; adjusted: AdjustedColor[] } {
	const adjusted: AdjustedColor[] = [];
	const { background } = palette;
	// The text moves toward black on a light background and white on a dark one: the only colors sure to pass.
	const extreme = luminance(background) > 0.18 ? "#000000" : "#ffffff";
	const foreground = lift(palette.foreground, extreme, background, AA_TEXT);
	if (foreground !== palette.foreground)
		adjusted.push({ role: "foreground", from: palette.foreground, to: foreground });
	const floor = (role: AdjustedColor["role"], color: string) => {
		const to = lift(color, foreground, background, UI_BOUNDARY);
		if (to !== color) adjusted.push({ role, from: color, to });
		return to;
	};
	const ansi: TerminalPalette["ansi"] = {};
	for (const key of TERMINAL_ANSI_KEYS) {
		const color = palette.ansi[key];
		if (color) ansi[key] = floor(key, color);
	}
	const cursor = palette.cursor ? floor("cursor", palette.cursor) : undefined;
	return {
		palette: { name: palette.name, background, foreground, ...(cursor ? { cursor } : {}), ansi },
		adjusted,
	};
}

/** The file's name without its folder and its last extension. */
function baseName(fileName: string): string {
	const name = fileName.split(/[\\/]/).pop() ?? fileName;
	const dot = name.lastIndexOf(".");
	return dot > 0 ? name.slice(0, dot) : name;
}

/** The scale for a point size, and the size itself when 50–200 % could not hold it. */
function scaleFor(size: number): Pick<TerminalImport, "fontScale" | "fontSizeClamped"> {
	const percent = (size / TERMINAL_BASE_FONT_PX) * 100;
	const fontScale = clampFontScale(percent);
	return Math.abs(fontScale - percent) > 5 ? { fontScale, fontSizeClamped: size } : { fontScale };
}

interface Collected {
	colors: Partial<Record<"background" | "foreground" | "cursor" | TerminalAnsiKey, string>>;
	fontSize?: number;
	unsupported: Set<string>;
}

function finish(source: TerminalImportSource, name: string, found: Collected): TerminalImportResult {
	const { background, foreground, cursor } = found.colors;
	const ansi: TerminalPalette["ansi"] = {};
	for (const key of TERMINAL_ANSI_KEYS) {
		const color = found.colors[key];
		if (color) ansi[key] = color;
	}
	// Colors without both a background and a text color cannot be held to the floor, so none of them is taken.
	const colorsIncomplete = Object.keys(found.colors).length > 0 && (!background || !foreground);
	const fitted =
		background && foreground
			? fitPalette({ name, background, foreground, ...(cursor ? { cursor } : {}), ansi })
			: null;
	const sized = found.fontSize !== undefined ? scaleFor(found.fontSize) : {};
	if (!fitted && sized.fontScale === undefined && found.unsupported.size === 0 && !colorsIncomplete)
		return { ok: false, reason: "empty" };
	return {
		ok: true,
		value: {
			source,
			...sized,
			...(fitted ? { palette: fitted.palette } : {}),
			...(colorsIncomplete ? { colorsIncomplete } : {}),
			adjusted: fitted?.adjusted ?? [],
			unsupported: [...found.unsupported],
		},
	};
}

const ANSI_BY_INDEX: readonly TerminalAnsiKey[] = TERMINAL_ANSI_KEYS;

function pointSize(value: string): number | undefined {
	const size = /^\d+(?:\.\d+)?$/.test(value.trim()) ? Number(value) : Number.NaN;
	return size > 0 && size <= 200 ? size : undefined;
}

/**
 * A Ghostty config: `key = value` lines, a `#` only starting a whole-line comment (so `#` in a value stays), a
 * quoted value unquoted, a repeated key kept each time (`palette`).
 */
export function parseGhosttyConfig(content: string): Array<[key: string, value: string]> {
	const entries: Array<[string, string]> = [];
	for (const raw of content.split(/\r?\n/)) {
		const line = raw.trim();
		if (!line || line.startsWith("#")) continue;
		const eq = line.indexOf("=");
		if (eq === -1) continue;
		const key = line.slice(0, eq).trim();
		let value = line.slice(eq + 1).trim();
		if (value.length >= 2 && /^(["']).*\1$/.test(value)) value = value.slice(1, -1);
		if (key) entries.push([key, value]);
	}
	return entries;
}

// Ghostty's palette index, as its parseInt(u8, s, 0) reads it: decimal or 0x/0o/0b, `_` only between digits.
const GHOSTTY_INDEX =
	/^(\d(?:[\d_]*\d)?|0x[\da-f](?:[\da-f_]*[\da-f])?|0o[0-7](?:[0-7_]*[0-7])?|0b[01](?:[01_]*[01])?)$/i;

function ghosttyIndex(text: string): number | null {
	if (!GHOSTTY_INDEX.test(text)) return null;
	const digits = text.replaceAll("_", "");
	const prefix = digits.slice(0, 2).toLowerCase();
	const radix = prefix === "0x" ? 16 : prefix === "0o" ? 8 : prefix === "0b" ? 2 : 10;
	return Number.parseInt(radix === 10 ? digits : digits.slice(2), radix);
}

export function readGhostty(content: string, fileName: string): TerminalImportResult {
	const found: Collected = { colors: {}, unsupported: new Set() };
	const color = (key: string, role: keyof Collected["colors"], value: string) => {
		const hex = normalizeHex(value);
		if (hex) found.colors[role] = hex;
		else found.unsupported.add(key);
	};
	for (const [key, value] of parseGhosttyConfig(content)) {
		if (key === "background" || key === "foreground") color(key, key, value);
		else if (key === "cursor-color") color(key, "cursor", value);
		else if (key === "font-size") {
			const size = pointSize(value);
			if (size === undefined) found.unsupported.add(key);
			else found.fontSize = size;
		} else if (key === "palette") {
			const eq = value.indexOf("=");
			const index = eq === -1 ? null : ghosttyIndex(value.slice(0, eq).trim());
			const role = index === null ? undefined : ANSI_BY_INDEX[index];
			const hex = eq === -1 ? null : normalizeHex(value.slice(eq + 1));
			// Indexes past 15 are the 256-color cube, which the panel draws itself.
			if (role && hex) found.colors[role] = hex;
			else found.unsupported.add(`palette ${eq === -1 ? value : value.slice(0, eq).trim()}`);
		} else found.unsupported.add(key);
	}
	return finish("ghostty", baseName(fileName), found);
}

/** A Kitty config: `key value` lines, a line starting with `\` continuing the last, `#` only a whole-line comment. */
export function parseKittyConfig(content: string): Array<[key: string, value: string]> {
	const lines: string[] = [];
	for (const raw of content.split(/\r?\n/)) {
		const line = raw.trimStart();
		if (line.startsWith("\\") && lines.length > 0) lines[lines.length - 1] += line.slice(1);
		else lines.push(line);
	}
	const entries: Array<[string, string]> = [];
	for (const line of lines) {
		if (line.startsWith("#")) continue;
		const match = /^([a-zA-Z][a-zA-Z0-9_-]*)\s+(.+)$/.exec(line.trim());
		if (match?.[1] && match[2]) entries.push([match[1], match[2].trim()]);
	}
	return entries;
}

export function readKitty(content: string, fileName: string): TerminalImportResult {
	const found: Collected = { colors: {}, unsupported: new Set() };
	for (const [key, value] of parseKittyConfig(content)) {
		const index = /^color(\d{1,3})$/.exec(key);
		const role: keyof Collected["colors"] | undefined =
			key === "background" || key === "foreground" || key === "cursor"
				? key
				: index?.[1] !== undefined
					? ANSI_BY_INDEX[Number(index[1])]
					: undefined;
		if (role) {
			const hex = normalizeHex(value);
			if (hex) found.colors[role] = hex;
			else found.unsupported.add(key);
		} else if (key === "font_size") {
			const size = pointSize(value);
			if (size === undefined) found.unsupported.add(key);
			else found.fontSize = size;
		} else found.unsupported.add(key);
	}
	return finish("kitty", baseName(fileName), found);
}

const WARP_NAMES = ["black", "red", "green", "yellow", "blue", "magenta", "cyan", "white"] as const;

function isRecord(value: unknown): value is Record<string, unknown> {
	return typeof value === "object" && value !== null && !Array.isArray(value);
}

/**
 * A Warp theme: `background`, `foreground`, `accent` (the cursor), `terminal_colors.normal` and `.bright`, a `name`.
 * A gradient or a background image is named as not imported; its first color does not stand in for it.
 */
export function readWarpTheme(content: string, fileName: string): TerminalImportResult {
	let value: unknown;
	try {
		const document = parseDocument(content, { logLevel: "silent", prettyErrors: false, uniqueKeys: true });
		if (document.errors.length > 0) return { ok: false, reason: "invalidYaml" };
		// A bounded alias expansion, so a file cannot grow without end.
		value = document.toJS({ maxAliasCount: 20 });
	} catch {
		return { ok: false, reason: "invalidYaml" };
	}
	if (!isRecord(value)) return { ok: false, reason: "notTheme" };
	const found: Collected = { colors: {}, unsupported: new Set() };
	const color = (key: string, role: keyof Collected["colors"]) => {
		if (!(key in value)) return;
		const hex = normalizeHex(value[key]);
		if (hex) found.colors[role] = hex;
		else found.unsupported.add(key);
	};
	color("background", "background");
	color("foreground", "foreground");
	color("accent", "cursor");
	const terminal = isRecord(value.terminal_colors) ? value.terminal_colors : {};
	for (const [row, offset] of [
		["normal", 0],
		["bright", 8],
	] as const) {
		const colors = terminal[row];
		if (!isRecord(colors)) continue;
		WARP_NAMES.forEach((name, index) => {
			const hex = normalizeHex(colors[name]);
			const role = ANSI_BY_INDEX[index + offset];
			if (hex && role) found.colors[role] = hex;
			else if (name in colors) found.unsupported.add(`terminal_colors.${row}.${name}`);
		});
	}
	for (const key of Object.keys(value)) {
		if (!["name", "details", "background", "foreground", "accent", "terminal_colors"].includes(key))
			found.unsupported.add(key);
	}
	if (!found.colors.background || !found.colors.foreground) return { ok: false, reason: "noColors" };
	const name =
		typeof value.name === "string" && value.name.trim() ? value.name.trim().slice(0, 80) : baseName(fileName);
	return finish("warp", name, found);
}

/** Which reader a file takes: a YAML file is a Warp theme, a `.conf` Kitty's, `key = value` lines Ghostty's. */
export function sourceOf(content: string, fileName: string): TerminalImportSource {
	const name = fileName.toLowerCase();
	if (/\.ya?ml$/.test(name)) return "warp";
	if (name.endsWith(".conf")) return "kitty";
	if (name.includes("ghostty")) return "ghostty";
	const lines = content.split(/\r?\n/).filter(line => line.trim() && !line.trimStart().startsWith("#"));
	return lines.some(line => /^\s*[\w-]+\s*=/.test(line)) ? "ghostty" : "kitty";
}

export function readTerminalFile(content: string, fileName: string): TerminalImportResult {
	if (!content.trim()) return { ok: false, reason: "empty" };
	const source = sourceOf(content, fileName);
	if (source === "warp") return readWarpTheme(content, fileName);
	return source === "kitty" ? readKitty(content, fileName) : readGhostty(content, fileName);
}

/**
 * Where Ghostty and Kitty keep their config on this computer (`~` is the host's home): the import offers the first
 * that reads, and a file picker otherwise.
 */
export const TERMINAL_CONFIG_PATHS: ReadonlyArray<{ source: "ghostty" | "kitty"; path: string }> = [
	{ source: "ghostty", path: "~/.config/ghostty/config" },
	{ source: "ghostty", path: "~/.config/ghostty/config.ghostty" },
	{ source: "ghostty", path: "~/Library/Application Support/com.mitchellh.ghostty/config" },
	{ source: "kitty", path: "~/.config/kitty/kitty.conf" },
];
