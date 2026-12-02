/**
 * The Terminal panel's look on this device (unit 12, Orca's terminal appearance): its text size and the colors a
 * person imported from Ghostty, Kitty or a Warp theme, and whether it may draw with the GPU (unit 14). All are the
 * device's own, kept in this page's storage beside each other (a phone's size is not the desktop's), and every open
 * panel and the settings preview follow a change at once. No palette means the app theme's (`--omp-ansi-*`); an imported one only ever holds colors that passed the
 * contrast floor when it was imported (terminal-import.ts).
 */
import type { ITheme } from "@xterm/xterm";
import { clampFontScale, FONT_SCALE_DEFAULT } from "./terminal-keys";

export const FONT_SCALE_KEY = "omp.terminalFontScale";
export const PALETTE_KEY = "omp.terminalPalette";
/** `off` when the person turned the GPU renderer off; nothing stored is on (terminal-gpu.ts decides where it can run). */
export const GPU_KEY = "omp.terminalGpu";

/** xterm's sixteen ANSI colors in order: the eight normal ones, then the bright row. */
export const TERMINAL_ANSI_KEYS = [
	"black",
	"red",
	"green",
	"yellow",
	"blue",
	"magenta",
	"cyan",
	"white",
	"brightBlack",
	"brightRed",
	"brightGreen",
	"brightYellow",
	"brightBlue",
	"brightMagenta",
	"brightCyan",
	"brightWhite",
] as const;
export type TerminalAnsiKey = (typeof TERMINAL_ANSI_KEYS)[number];

export interface TerminalPalette {
	/** What the person imported it from: the theme's own name or the file's. */
	name: string;
	background: string;
	foreground: string;
	cursor?: string;
	/** The colors the source set; the rest stay the app theme's. */
	ansi: Partial<Record<TerminalAnsiKey, string>>;
}

const HEX = /^#[0-9a-f]{6}$/;

/** A stored palette, or null when there is none or it is not one (a hand-edited or older value is dropped). */
export function asPalette(value: unknown): TerminalPalette | null {
	if (typeof value !== "object" || value === null || Array.isArray(value)) return null;
	const raw = value as Record<string, unknown>;
	const hex = (color: unknown) => (typeof color === "string" && HEX.test(color) ? color : undefined);
	const background = hex(raw.background);
	const foreground = hex(raw.foreground);
	if (typeof raw.name !== "string" || !background || !foreground) return null;
	const ansi: TerminalPalette["ansi"] = {};
	const source = typeof raw.ansi === "object" && raw.ansi !== null ? (raw.ansi as Record<string, unknown>) : {};
	for (const key of TERMINAL_ANSI_KEYS) {
		const color = hex(source[key]);
		if (color) ansi[key] = color;
	}
	const cursor = hex(raw.cursor);
	return { name: raw.name, background, foreground, ...(cursor ? { cursor } : {}), ansi };
}

function read(key: string): string | null {
	try {
		return window.localStorage.getItem(key);
	} catch {
		return null;
	}
}

/** Storage may be blocked (private mode): the change still applies until the page closes. */
function write(key: string, value: string | null): void {
	try {
		if (value === null) window.localStorage.removeItem(key);
		else window.localStorage.setItem(key, value);
	} catch {}
}

let fontScale: number | undefined;
let palette: TerminalPalette | null | undefined;
let gpu: boolean | undefined;
const listeners = new Set<() => void>();

export function terminalFontScale(): number {
	if (fontScale === undefined) {
		const stored = Number(read(FONT_SCALE_KEY));
		fontScale = stored > 0 ? clampFontScale(stored) : FONT_SCALE_DEFAULT;
	}
	return fontScale;
}

export function terminalPalette(): TerminalPalette | null {
	if (palette === undefined) {
		try {
			palette = asPalette(JSON.parse(read(PALETTE_KEY) ?? "null"));
		} catch {
			palette = null;
		}
	}
	return palette;
}

/** Whether terminals may draw with the GPU here (on unless turned off; terminal-gpu.ts keeps a software GPU off). */
export function terminalGpuEnabled(): boolean {
	gpu ??= read(GPU_KEY) !== "off";
	return gpu;
}

function changed(): void {
	for (const listener of listeners) listener();
}

export function setTerminalFontScale(percent: number): void {
	const next = clampFontScale(percent);
	if (next === terminalFontScale()) return;
	fontScale = next;
	write(FONT_SCALE_KEY, String(next));
	changed();
}

/** Null goes back to the app theme's colors. */
export function setTerminalPalette(next: TerminalPalette | null): void {
	palette = next;
	write(PALETTE_KEY, next ? JSON.stringify(next) : null);
	changed();
}

export function setTerminalGpu(on: boolean): void {
	if (on === terminalGpuEnabled()) return;
	gpu = on;
	write(GPU_KEY, on ? null : "off");
	changed();
}

/** Calls `listener` on every change here or in another window of this page's origin. */
export function subscribeTerminalAppearance(listener: () => void): () => void {
	listeners.add(listener);
	const onStorage = (event: StorageEvent) => {
		if (event.key !== null && event.key !== FONT_SCALE_KEY && event.key !== PALETTE_KEY && event.key !== GPU_KEY)
			return;
		fontScale = undefined;
		palette = undefined;
		gpu = undefined;
		listener();
	};
	window.addEventListener("storage", onStorage);
	return () => {
		listeners.delete(listener);
		window.removeEventListener("storage", onStorage);
	};
}

/** `theme` (the app theme's) with the imported colors over it. */
export function withPalette(theme: ITheme, colors: TerminalPalette | null): ITheme {
	if (!colors) return theme;
	return {
		...theme,
		...colors.ansi,
		background: colors.background,
		foreground: colors.foreground,
		cursor: colors.cursor ?? colors.foreground,
		cursorAccent: colors.background,
	};
}
