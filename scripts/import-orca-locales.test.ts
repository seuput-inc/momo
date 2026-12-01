/**
 * Which of Orca's translations the regional dictionaries take (scripts/import-orca-locales.ts): only a Momo string
 * whose English is Orca's English, with Orca's `{{slots}}` renamed to Momo's `{slots}`, and nothing that would show a
 * different slot, a nested key, markup or Orca's name.
 */
import { describe, expect, it } from "vitest";
import { en } from "../src/renderer/locales/en";
import { REGIONAL_UI_LANGUAGES } from "../src/shared/ui-language";
import { ORCA_LOCALE_FILES, regionalCatalog } from "./import-orca-locales";

/** A Momo key and its English text, picked from the real catalog by its shape. */
function momoKey(match: (text: string) => boolean): [string, string] {
	const entry = Object.entries(en).find(([, text]) => match(text));
	if (!entry) throw new Error("no such English string in en.ts");
	return entry;
}

describe("regionalCatalog", () => {
	it("takes a translation whose English matches, ignoring case and contractions", () => {
		const [cancelKey] = momoKey(text => text === "Cancel");
		const [couldntKey, couldnt] = momoKey(text => /^Couldn't load [a-z ]+$/.test(text));
		const catalog = regionalCatalog(
			{ "a.cancel": "CANCEL", "a.failed": couldnt.replace("Couldn't", "Could not") },
			{ "a.cancel": "キャンセル", "a.failed": "読み込めませんでした" },
		);
		expect(catalog[cancelKey]).toBe("キャンセル");
		expect(catalog[couldntKey]).toBe("読み込めませんでした");
	});

	it("renames Orca's slots to Momo's in the order the English holds them, even where the translation reorders them", () => {
		const [key, english] = momoKey(text => /^Remove \{folder\}$/.test(text));
		expect(english).toBe("Remove {folder}");
		expect(regionalCatalog({ x: "Remove {{value0}}" }, { x: "{{value0}} を削除" })[key]).toBe("{folder} を削除");
		const [twoKey, two] = momoKey(text => /^\{(\w+)\} of \{(\w+)\}$/.test(text));
		const [, first, second] = /^\{(\w+)\} of \{(\w+)\}$/.exec(two) ?? [];
		expect(regionalCatalog({ x: "{{a}} of {{b}}" }, { x: "{{b}} 中的 {{a}}" })[twoKey]).toBe(
			`{${second}} 中的 {${first}}`,
		);
	});

	it("leaves out what it cannot carry over, so English shows instead", () => {
		const [key] = momoKey(text => text === "Cancel");
		for (const translated of [
			"$t(common.cancel)", // a nested key
			"<0>Abbrechen</0>", // markup of Orca's Trans component
			"Orca abbrechen", // Orca's name where the English has none
			"Abbrechen {{extra}}", // a slot the English does not have
			"Cancel", // the English itself
			"  ", // empty
		]) {
			expect(regionalCatalog({ x: "Cancel" }, { x: translated })[key], translated).toBeUndefined();
		}
		const [slotKey] = momoKey(text => /^Remove \{folder\}$/.test(text));
		expect(regionalCatalog({ x: "Remove {{value0}}" }, { x: "Entfernen" })[slotKey]).toBeUndefined();
		expect(regionalCatalog({ x: "Remove {{a}} {{b}}" }, { x: "{{a}} {{b}}" })[slotKey]).toBeUndefined();
	});

	it("takes the translation most Orca keys with the same English agree on", () => {
		const [key] = momoKey(text => text === "Cancel");
		const catalog = regionalCatalog(
			{ a: "Cancel", b: "Cancel", c: "Cancel" },
			{ a: "Annuler", b: "Abandonner", c: "Annuler" },
		);
		expect(catalog[key]).toBe("Annuler");
	});

	it("names an Orca catalog for every regional language", () => {
		expect(Object.keys(ORCA_LOCALE_FILES).sort()).toEqual([...REGIONAL_UI_LANGUAGES].sort());
	});
});
