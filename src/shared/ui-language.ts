/** UI languages shipped by the GUI, in switcher cycle order. Shared by main (menus, tray) and renderer. */
export const UI_LANGUAGES = ["en", "ko", "ja", "zh-CN", "zh-TW", "de", "es", "fr", "pt-BR", "ru", "tr"] as const;

export type UiLanguage = (typeof UI_LANGUAGES)[number];

/**
 * The languages whose dictionaries carry every key (`locales.test.ts`). The others (`src/renderer/locales/<lang>.ts`,
 * from Orca's catalogs) hold what they translate and read English for the rest.
 */
export const FULL_UI_LANGUAGES = ["en", "ko"] as const satisfies readonly UiLanguage[];
export const REGIONAL_UI_LANGUAGES = ["ja", "zh-CN", "zh-TW", "de", "es", "fr", "pt-BR", "ru", "tr"] as const;

/** The saved choice: a language, or `system` to follow the OS (browser) language list. */
export const UI_LANGUAGE_SYSTEM = "system";
export type UiLanguagePreference = UiLanguage | typeof UI_LANGUAGE_SYSTEM;

/** Autonyms shown in language pickers: each in its own script, so someone stuck in a language they cannot read finds theirs. */
export const UI_LANGUAGE_NAMES: Record<UiLanguage, string> = {
	en: "English",
	ko: "한국어",
	ja: "日本語",
	"zh-CN": "简体中文",
	"zh-TW": "繁體中文",
	de: "Deutsch",
	es: "Español",
	fr: "Français",
	"pt-BR": "Português (Brasil)",
	ru: "Русский",
	tr: "Türkçe",
};

export function isUiLanguage(value: unknown): value is UiLanguage {
	return typeof value === "string" && (UI_LANGUAGES as readonly string[]).includes(value);
}

export function isUiLanguagePreference(value: unknown): value is UiLanguagePreference {
	return value === UI_LANGUAGE_SYSTEM || isUiLanguage(value);
}

/**
 * One OS/browser locale tag (`ja-JP`, `zh-Hant-HK`, `de_DE.UTF-8`, …) as a UI language, or null when none fits.
 * Chinese goes by script, then region: Hant, TW, HK and MO read Traditional; everything else Simplified.
 */
function matchUiLanguage(tag: string): UiLanguage | null {
	const [language = "", ...subtags] = tag.trim().split(/[.@]/)[0].replace(/_/g, "-").split("-");
	const base = language.toLowerCase();
	if (!/^[a-z]{2,3}$/.test(base)) return null;
	if (base === "zh") {
		const script = subtags[0]?.length === 4 ? subtags[0].toLowerCase() : null;
		if (script === "hant") return "zh-TW";
		if (script === "hans") return "zh-CN";
		const region = subtags[script ? 1 : 0]?.toUpperCase();
		return region === "TW" || region === "HK" || region === "MO" ? "zh-TW" : "zh-CN";
	}
	if (base === "pt") return "pt-BR";
	return UI_LANGUAGES.find(lang => lang === base) ?? null;
}

/**
 * The UI language for an OS/browser preference list (`navigator.languages`), first fit wins: a person who reads
 * Italian, then Japanese, gets Japanese. English when nothing fits.
 */
export function uiLanguageFromLocales(tags: readonly (string | undefined)[]): UiLanguage {
	for (const tag of tags) {
		const match = tag ? matchUiLanguage(tag) : null;
		if (match) return match;
	}
	return "en";
}

/** Maps an OS/browser locale tag (`ko-KR`, `en-GB`, …) to a UI language, falling back to English. */
export function uiLanguageFromLocale(locale: string | undefined): UiLanguage {
	return uiLanguageFromLocales([locale]);
}

/** Next language in the switcher cycle. */
export function nextUiLanguage(lang: UiLanguage): UiLanguage {
	return UI_LANGUAGES[(UI_LANGUAGES.indexOf(lang) + 1) % UI_LANGUAGES.length];
}

/** BCP 47 tag for Intl formatting. */
export const UI_LANGUAGE_INTL: Record<UiLanguage, string> = {
	en: "en-US",
	ko: "ko-KR",
	ja: "ja-JP",
	"zh-CN": "zh-CN",
	"zh-TW": "zh-TW",
	de: "de-DE",
	es: "es-ES",
	fr: "fr-FR",
	"pt-BR": "pt-BR",
	ru: "ru-RU",
	tr: "tr-TR",
};

/** A language every dictionary of Momo's own holds: the full UI dictionaries, main's strings and the native shell's. */
export type FullUiLanguage = (typeof FULL_UI_LANGUAGES)[number];

/**
 * The language to read from a text source written only in English and Korean (main's dialogs, the app menu and
 * tray, notifications and push text, the settings schema overlay, templates): any other UI language reads English.
 */
export function fullUiLanguage(lang: UiLanguage): FullUiLanguage {
	return lang === "ko" ? "ko" : "en";
}
