/**
 * The regional dictionaries (ja, zh-CN, zh-TW, de, es, fr, pt-BR, ru, tr; scripts/import-orca-locales.ts from Orca's
 * catalogs) hold only what they translate and read English for the rest (lib/i18n.tsx). What each one holds must be
 * a key English has, with exactly English's `{placeholders}`, never empty, never Orca's name: a stale key, a dropped
 * or invented placeholder or a blank shows the person a broken string. en/ko parity is locales.test.ts.
 */
import { describe, expect, it } from "vitest";
import { REGIONAL_UI_LANGUAGES, UI_LANGUAGE_NAMES } from "../../shared/ui-language";
import { de } from "./de";
import { en } from "./en";
import { es } from "./es";
import { fr } from "./fr";
import { ja } from "./ja";
import { ko } from "./ko";
import { ptBR } from "./pt-BR";
import { regionalExtra } from "./regional-extra";
import { ru } from "./ru";
import { tr } from "./tr";
import { zhCN } from "./zh-CN";
import { zhTW } from "./zh-TW";

const REGIONAL: Record<(typeof REGIONAL_UI_LANGUAGES)[number], Record<string, string>> = {
	ja,
	"zh-CN": zhCN,
	"zh-TW": zhTW,
	de,
	es,
	fr,
	"pt-BR": ptBR,
	ru,
	tr,
};

const placeholders = (text: string): string[] => [...new Set([...text.matchAll(/\{(\w+)\}/g)].map(m => m[1]))].sort();

/** The words a person needs to find their way back to the language setting, in every language. */
const WAY_BACK = [
	"settings.title",
	"settings.general.language",
	"settings.gui.language",
	"settings.gui.languageSystem",
];

describe.each(REGIONAL_UI_LANGUAGES)("%s dictionary", lang => {
	const dict = REGIONAL[lang];

	it("holds only keys English has", () => {
		expect(Object.keys(dict).filter(key => !Object.hasOwn(en, key))).toEqual([]);
	});

	it("never holds an empty string", () => {
		expect(Object.entries(dict).filter(([, text]) => !text.trim())).toEqual([]);
	});

	it("keeps exactly English's placeholders in every string", () => {
		const mismatched = Object.entries(dict)
			.filter(([key, text]) => placeholders(text).join() !== placeholders(en[key] ?? "").join())
			.map(([key, text]) => `${key}: ${text} ≠ ${en[key]}`);
		expect(mismatched).toEqual([]);
		// And every brace is a placeholder: a stray one would read as a slot English never fills.
		expect(Object.entries(dict).filter(([, text]) => /\{(?!\w+\})|(?<!\{\w+)\}/.test(text))).toEqual([]);
	});

	it("never says Orca where English does not", () => {
		const orca = (text: string) => text.match(/\borca\b/gi)?.length ?? 0;
		expect(Object.entries(dict).filter(([key, text]) => orca(text) !== orca(en[key] ?? ""))).toEqual([]);
	});

	it("translates the way back to the language setting, and a real share of the interface", () => {
		for (const key of WAY_BACK) expect(dict[key], key).not.toBe(en[key]);
		for (const key of WAY_BACK) expect(dict[key], key).toBeTruthy();
		expect(Object.keys(dict).length).toBeGreaterThan(1500);
	});

	it("holds every hand-written Momo-only key", () => {
		expect(dict).toMatchObject(regionalExtra[lang]);
		expect(Object.keys(regionalExtra[lang]).filter(key => !Object.hasOwn(ko, key))).toEqual([]);
	});
});

describe("regional strings a person reads", () => {
	it("German: long labels stay whole words, not cut or abbreviated", () => {
		expect(de["titlebar.toggleSidebar"]).toBe("Seitenleiste ein-/ausblenden");
		expect(de["settings.gui.languageSystem"]).toBe("Systemsprache ({language})");
		expect(UI_LANGUAGE_NAMES.de).toBe("Deutsch");
	});

	it("Japanese: a folder name fills its placeholder in Japanese word order", () => {
		expect(ja["workspaceDirs.removeFor"]).toBe("{folder} を削除");
		expect(ja["fileCard.saved"]).toBe("{path} に保存しました");
	});

	it("Traditional Chinese: errors are Traditional, not Simplified", () => {
		expect(zhTW["chat.history.failed"]).toBe("無法載入較早的訊息。");
		expect(zhCN["chat.history.failed"]).not.toBe(zhTW["chat.history.failed"]);
		expect(zhTW["markdown.localLinkFailed"]).toBe("無法開啟 {url}");
	});
});
