/**
 * The Preview's home page and the search engine its address field sends plain words to (Orca's browser home page
 * and default search engine, `settings/browser/BrowserHomePageSetting.tsx` and `BrowserSearchEngineSetting.tsx`,
 * MIT: a home page opens in every new tab, a search engine takes what is not an address). Momo keeps Google,
 * DuckDuckGo and Bing, plus a custom address template; Orca's Kagi session link is not offered (the owner's
 * decision, 1 Dec 2026). Main checks both prefs before it stores them, and the renderer reads a stored value through
 * the same parsers, so a value written another way can never send a search or a new tab elsewhere.
 */
import { previewUrl } from "./preview";

/** Pref: the address every new Preview tab opens (`""` or absent = the start page). */
export const PREVIEW_HOME_PREF = "previewHomePage";
/** Pref: `{engine, template?}` for what the address field does not read as an address. */
export const PREVIEW_SEARCH_PREF = "previewSearch";

export const PREVIEW_SEARCH_ENGINES = ["google", "duckduckgo", "bing", "custom"] as const;
export type PreviewSearchEngine = (typeof PREVIEW_SEARCH_ENGINES)[number];
export interface PreviewSearch {
	engine: PreviewSearchEngine;
	/** The custom engine's address with `%s` where the words go; only for `custom`. */
	template?: string;
}
export const DEFAULT_PREVIEW_SEARCH: PreviewSearch = { engine: "google" };
/** The placeholder a custom template marks the words with (Chrome's own spelling for a site search). */
export const PREVIEW_SEARCH_PLACEHOLDER = "%s";
/** The longest custom template or home page kept. */
const ADDRESS_MAX = 2048;

const BUILT_IN: Record<Exclude<PreviewSearchEngine, "custom">, { label: string; template: string }> = {
	google: { label: "Google", template: "https://www.google.com/search?q=%s" },
	duckduckgo: { label: "DuckDuckGo", template: "https://duckduckgo.com/?q=%s" },
	bing: { label: "Bing", template: "https://www.bing.com/search?q=%s" },
};

/** The name a built-in engine is shown by (brand names, the same in every language); null for `custom`. */
export function previewSearchLabel(engine: PreviewSearchEngine): string | null {
	return engine === "custom" ? null : BUILT_IN[engine].label;
}

/**
 * A custom search template as kept, or null when it is no usable one: an http(s) address without a user name,
 * password or control character, with exactly one `%s`, that is still such an address once words are put in (so
 * `%s` cannot sit in the scheme or host, where the words would pick the server).
 */
export function previewSearchTemplate(value: unknown): string | null {
	if (typeof value !== "string") return null;
	const template = value.trim();
	if (!template || template.length > ADDRESS_MAX) return null;
	// Tabs, line breaks and other control characters the URL parser would quietly drop are no part of a template.
	if (/[\u0000-\u001f\u007f]/.test(template)) return null;
	if (template.split(PREVIEW_SEARCH_PLACEHOLDER).length !== 2) return null;
	const probe = (words: string) => previewUrl(template.replace(PREVIEW_SEARCH_PLACEHOLDER, words));
	const first = probe("a");
	const second = probe("b%2Fc");
	if (!first || !second) return null;
	// Words that change where the search goes are not a search: the scheme, host and port stay the template's.
	return new URL(first).origin === new URL(second).origin ? template : null;
}

/** Whether `value` may be stored as the search pref: a built-in engine, or `custom` with a usable template. */
export function isPreviewSearch(value: unknown): value is PreviewSearch {
	if (!value || typeof value !== "object" || Array.isArray(value)) return false;
	const { engine, template } = value as { engine?: unknown; template?: unknown };
	if (!PREVIEW_SEARCH_ENGINES.includes(engine as PreviewSearchEngine)) return false;
	if (engine === "custom") return previewSearchTemplate(template) === template;
	return template === undefined;
}

/** The stored search pref, or the default (Google) for anything else, a broken custom template included. */
export function parsePreviewSearch(stored: unknown): PreviewSearch {
	return isPreviewSearch(stored) ? stored : DEFAULT_PREVIEW_SEARCH;
}

/** The address that searches `query` with `search`. */
export function previewSearchUrl(query: string, search: PreviewSearch): string {
	const template =
		(search.engine === "custom" ? previewSearchTemplate(search.template) : BUILT_IN[search.engine].template) ??
		BUILT_IN.google.template;
	// A lone surrogate (half an emoji pasted) would make `encodeURIComponent` throw: it is sent as U+FFFD instead.
	return template.replace(PREVIEW_SEARCH_PLACEHOLDER, encodeURIComponent(query.toWellFormed()));
}

/** The home page as kept: an http(s) address (no user name or password), or null for none or anything else. */
export function previewHomePage(stored: unknown): string | null {
	if (typeof stored !== "string") return null;
	const text = stored.trim();
	return text && text.length <= ADDRESS_MAX ? previewUrl(text) : null;
}

/** Whether `value` may be stored as the home page pref: `""` (none) or an http(s) address. */
export function isPreviewHomePage(value: unknown): value is string {
	return value === "" || (typeof value === "string" && previewHomePage(value) === value);
}
