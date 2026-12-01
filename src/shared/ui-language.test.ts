/**
 * The UI language a person's OS (browser) language list resolves to under "System", and the languages Momo's own
 * en/ko-only text sources read for every other one.
 */
import { describe, expect, it } from "vitest";
import {
	FULL_UI_LANGUAGES,
	fullUiLanguage,
	isUiLanguage,
	isUiLanguagePreference,
	nextUiLanguage,
	REGIONAL_UI_LANGUAGES,
	UI_LANGUAGE_INTL,
	UI_LANGUAGE_NAMES,
	UI_LANGUAGES,
	type UiLanguage,
	uiLanguageFromLocale,
	uiLanguageFromLocales,
} from "./ui-language";

describe("uiLanguageFromLocales", () => {
	it.each([
		["ja-JP", "ja"],
		["ja", "ja"],
		["de-DE", "de"],
		["de-AT", "de"],
		["de_DE.UTF-8", "de"],
		["ko-KR", "ko"],
		["ko", "ko"],
		["en-GB", "en"],
		["fr-CA", "fr"],
		["es-419", "es"],
		["pt-BR", "pt-BR"],
		["pt-PT", "pt-BR"],
		["ru-RU", "ru"],
		["tr-TR", "tr"],
		// Chinese by script first, then region.
		["zh-Hant", "zh-TW"],
		["zh-Hant-TW", "zh-TW"],
		["zh-TW", "zh-TW"],
		["zh-HK", "zh-TW"],
		["zh-MO", "zh-TW"],
		["zh_TW", "zh-TW"],
		["zh-Hans-HK", "zh-CN"],
		["zh-Hans", "zh-CN"],
		["zh-CN", "zh-CN"],
		["zh-SG", "zh-CN"],
		["zh", "zh-CN"],
	])("reads %s as %s", (tag, lang) => {
		expect(uiLanguageFromLocales([tag])).toBe(lang);
		expect(uiLanguageFromLocale(tag)).toBe(lang);
	});

	it("takes the first language it ships, walking the whole preference list", () => {
		expect(uiLanguageFromLocales(["it-IT", "ja-JP", "de-DE"])).toBe("ja");
		expect(uiLanguageFromLocales(["nl-NL", "pl", "zh-HK"])).toBe("zh-TW");
		expect(uiLanguageFromLocales(["ko-KR", "en-US"])).toBe("ko");
	});

	it.each([
		[[]],
		[[undefined]],
		[[""]],
		[["C"]],
		[["POSIX"]],
		[["xx-YY"]],
		[["123"]],
		[["it-IT", "nl"]],
		[["-"]],
		[["english"]],
	])("falls back to English for %j", tags => {
		expect(uiLanguageFromLocales(tags)).toBe("en");
	});
});

describe("the language list", () => {
	it("splits into the full dictionaries and the regional ones, each named in its own script", () => {
		expect([...FULL_UI_LANGUAGES, ...REGIONAL_UI_LANGUAGES].sort()).toEqual([...UI_LANGUAGES].sort());
		expect(UI_LANGUAGE_NAMES).toMatchObject({ ja: "日本語", de: "Deutsch", "zh-TW": "繁體中文", ko: "한국어" });
		for (const lang of UI_LANGUAGES)
			expect(new Intl.Locale(UI_LANGUAGE_INTL[lang]).language).toBe(lang.split("-")[0]);
	});

	it("cycles through every language and back", () => {
		const seen: UiLanguage[] = [UI_LANGUAGES[0]];
		while (seen.length <= UI_LANGUAGES.length) seen.push(nextUiLanguage(seen[seen.length - 1]));
		expect(seen.slice(0, -1)).toEqual([...UI_LANGUAGES]);
		expect(seen.at(-1)).toBe("en");
	});

	it("accepts System as a saved choice but not as a language", () => {
		expect(isUiLanguagePreference("system")).toBe(true);
		expect(isUiLanguage("system")).toBe(false);
		for (const lang of UI_LANGUAGES) expect(isUiLanguagePreference(lang)).toBe(true);
		for (const other of ["", "zh", "pt", "EN", "ja-JP", null, 1]) expect(isUiLanguagePreference(other)).toBe(false);
	});

	it("reads English from an en/ko-only source for every language but Korean", () => {
		expect(UI_LANGUAGES.map(fullUiLanguage)).toEqual(UI_LANGUAGES.map(lang => (lang === "ko" ? "ko" : "en")));
	});
});
