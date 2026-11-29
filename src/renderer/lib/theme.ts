/**
 * Theme application for momo.
 *
 * Single source of truth for design tokens is the stylesheets
 * `theme-dark.css` (`:root`) and `theme-light.css` (`:root[data-theme="light"]`).
 * This module only resolves the mode and flips the `data-theme` attribute;
 * it holds no color values itself.
 */

export type ThemeMode = "dark" | "light" | "system";
export type ResolvedTheme = "dark" | "light";

export const THEME_SCHEME_STORAGE_KEY = "omp.themeScheme";
/** JSON `{light?: "#rrggbb", dark?: "#rrggbb"}`: the page background pre-paint.js paints per OS scheme (lib/themes.ts storePaint). */
export const THEME_PAINT_STORAGE_KEY = "omp.themePaint";

/** Synchronous boot mode mirrored by pre-paint.js before preferences IPC exists; follows the OS until a choice is saved. */
export function readPrepaintThemeMode(): ThemeMode {
	if (typeof window === "undefined") return "system";
	try {
		const value = window.localStorage?.getItem(THEME_SCHEME_STORAGE_KEY);
		return value === "dark" || value === "light" || value === "system" ? value : "system";
	} catch {
		return "system";
	}
}

function getDarkMedia(): MediaQueryList | null {
	if (typeof window === "undefined" || typeof window.matchMedia !== "function") return null;
	return window.matchMedia("(prefers-color-scheme: dark)");
}

/** Resolve "system" against the OS preference; identity otherwise. */
export function resolveTheme(mode: ThemeMode): ResolvedTheme {
	return mode === "system" ? (getDarkMedia()?.matches ? "dark" : "light") : mode;
}

/**
 * Removes any inline `--omp-*` / `--sc-*` token overrides from <html> so the
 * stylesheet themes (theme-dark.css / theme-light.css) take over again.
 */
export function clearInlineThemeTokens(): void {
	const style = document.documentElement.style;
	const toRemove: string[] = [];
	for (let i = 0; i < style.length; i++) {
		const prop = style[i];
		if (prop?.startsWith("--omp-") || prop?.startsWith("--sc-")) toRemove.push(prop);
	}
	for (const prop of toRemove) style.removeProperty(prop);
}

let lastAppliedMode: ThemeMode | null = null;
let customTokensActive = false;

/**
 * Marks a full custom token set (lib/themes.ts) as applied for the given
 * mode ("system" while the System pair shows). While active, re-applying the
 * SAME mode (e.g. the App effect re-firing on an unrelated font-size change)
 * keeps the custom tokens instead of clearing them. Switching to a different
 * mode still clears, so explicit dark/light/system switches always win.
 */
export function markCustomThemeTokens(mode: ThemeMode): void {
	lastAppliedMode = mode;
	customTokensActive = true;
}

/**
 * Applies the theme by setting `data-theme` on <html>. Also mirrors the
 * resolved scheme into the `color-scheme` meta so native controls and
 * scrollbars match. Clears custom inline token overrides unless this is a
 * same-mode re-fire while a custom theme is active (see markCustomThemeTokens).
 */
export function applyTheme(mode: ThemeMode): void {
	const isSameModeRefire = customTokensActive && mode === lastAppliedMode;
	lastAppliedMode = mode;
	if (!isSameModeRefire) {
		customTokensActive = false;
		clearInlineThemeTokens();
	}
	const resolved = resolveTheme(mode);
	const style = document.documentElement.style;
	style.removeProperty("background-color");
	style.removeProperty("color-scheme");
	document.documentElement.setAttribute("data-theme", resolved);
	let meta = document.querySelector<HTMLMetaElement>('meta[name="color-scheme"]');
	if (!meta) {
		meta = document.createElement("meta");
		meta.name = "color-scheme";
		document.head.append(meta);
	}
	meta.content = resolved;
}

/** A saved size scales the whole UI. Without one, only the conversation uses the denser reading sizes. */
export function applyFontSize(size: number | undefined): void {
	document.documentElement.toggleAttribute("data-custom-font-size", size !== undefined);
	const scaled = `calc(${size ?? 15}px * var(--phone-type-scale, 1))`;
	document.body.style.fontSize = scaled;
	document.documentElement.style.setProperty("--gui-font-size", scaled);
}

/**
 * Subscribes to OS theme changes and re-applies while in "system" mode.
 * Returns an unsubscribe function.
 */
export function watchSystemTheme(mode: ThemeMode, onResolved: (theme: ResolvedTheme) => void): () => void {
	const darkMedia = getDarkMedia();
	if (mode !== "system" || !darkMedia) return () => {};
	const handler = (e: MediaQueryListEvent) => onResolved(e.matches ? "dark" : "light");
	darkMedia.addEventListener("change", handler);
	return () => darkMedia.removeEventListener("change", handler);
}
