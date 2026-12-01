/**
 * Writes the regional UI dictionaries (`src/renderer/locales/<lang>.ts`) from Orca's interface catalogs
 * (https://github.com/stablyai/orca, MIT, Copyright (c) 2026 Lovecast Inc.; THIRD_PARTY_NOTICES.txt names the files).
 *
 *   bun scripts/import-orca-locales.ts <orca checkout>
 *
 * Only a Momo string whose English text is Orca's English text, word for word (`shape`), takes Orca's translation:
 * the same words mean the same thing there. Orca's `{{name}}` slots become Momo's `{name}` slots in the order the
 * English text holds them; a translation that names a different set, nests another key (`$t(`), carries markup
 * or says "Orca" where the English does not is left out. Every other key falls back to English at run time
 * (`translateForLang` in src/renderer/lib/i18n.tsx), so a missing translation never shows a raw key.
 */
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { en } from "../src/renderer/locales/en";
import { REGIONAL_UI_LANGUAGES, type UiLanguage } from "../src/shared/ui-language";

/** Orca's catalog file for each of Momo's regional languages. */
export const ORCA_LOCALE_FILES: Record<(typeof REGIONAL_UI_LANGUAGES)[number], string> = {
	ja: "ja.json",
	"zh-CN": "zh.json",
	"zh-TW": "zh-Hant.json",
	de: "de.json",
	es: "es.json",
	fr: "fr.json",
	"pt-BR": "pt.json",
	ru: "ru.json",
	tr: "tr.json",
};

/** The Orca commit the dictionaries were read from (the chat port's, scripts/generate-third-party-notices.ts). */
export const ORCA_LOCALES_COMMIT = "d75eb51c0c1a4f66ce5be4c6287d2d9cc27b878f";

type Catalog = Record<string, string>;

function flatten(tree: unknown, prefix = "", out: Catalog = {}): Catalog {
	for (const [key, value] of Object.entries(tree as Record<string, unknown>)) {
		const path = prefix ? `${prefix}.${key}` : key;
		if (typeof value === "string") out[path] = value;
		else if (value && typeof value === "object") flatten(value, path, out);
	}
	return out;
}

const MOMO_SLOT = /\{(\w+)\}/g;
const ORCA_SLOT = /\{\{\s*(\w+)\s*\}\}/g;

/** Spellings of the same words: a contraction and its long form. */
const CONTRACTIONS: Array<[RegExp, string]> = [
	[/\bcouldn't\b/g, "could not"],
	[/\bcan't\b/g, "cannot"],
	[/\bisn't\b/g, "is not"],
	[/\baren't\b/g, "are not"],
	[/\bwasn't\b/g, "was not"],
	[/\bdoesn't\b/g, "does not"],
	[/\bdon't\b/g, "do not"],
	[/\bdidn't\b/g, "did not"],
	[/\bhasn't\b/g, "has not"],
	[/\bwon't\b/g, "will not"],
	[/\bit's\b/g, "it is"],
];

/**
 * The text with every slot blanked, letter case, contractions and the typographic variants of one character made
 * one, for matching: "Split right" and "Split Right", "Couldn't save" and "Could not save" say the same.
 */
function shape(text: string): string {
	let out = text
		.replace(ORCA_SLOT, "{}")
		.replace(MOMO_SLOT, "{}")
		.replace(/\.\.\./g, "…")
		.replace(/[‘’]/g, "'")
		.replace(/[“”]/g, '"')
		.trim()
		.toLowerCase();
	for (const [long, short] of CONTRACTIONS) out = out.replace(long, short);
	return out;
}

const slots = (text: string, pattern: RegExp): string[] => [...text.matchAll(pattern)].map(match => match[1]);
const orcaMentions = (text: string): number => text.match(/\borca\b/gi)?.length ?? 0;

/** Orca's translation of one English string, rewritten to Momo's slots; null when it cannot be carried over. */
function carry(momoEnglish: string, orcaEnglish: string, translated: string): string | null {
	if (!translated.trim() || translated === orcaEnglish) return null;
	if (/\$t\(|<\/?\w|\{\{\s*[^\w\s]/.test(translated)) return null;
	if (orcaMentions(translated) !== orcaMentions(momoEnglish)) return null;
	const momoSlots = slots(momoEnglish, MOMO_SLOT);
	const orcaSlots = slots(orcaEnglish, ORCA_SLOT);
	if (momoSlots.length !== orcaSlots.length) return null;
	const rename = new Map(orcaSlots.map((name, index) => [name, momoSlots[index]]));
	let unknown = false;
	const text = translated.replace(ORCA_SLOT, (_match, name: string) => {
		const momo = rename.get(name);
		if (momo === undefined) unknown = true;
		return `{${momo}}`;
	});
	// A single brace left after the rewrite would read as a Momo slot that the English does not have.
	if (unknown || /\{(?!\w+\})|(?<!\{\w+)\}/.test(text)) return null;
	const want = [...new Set(momoSlots)].sort().join();
	return [...new Set(slots(text, MOMO_SLOT))].sort().join() === want ? text : null;
}

export function regionalCatalog(orcaEnglish: Catalog, orcaTranslated: Catalog): Catalog {
	const byShape = new Map<string, string[]>();
	for (const [key, text] of Object.entries(orcaEnglish)) {
		const list = byShape.get(shape(text));
		if (list) list.push(key);
		else byShape.set(shape(text), [key]);
	}
	const out: Catalog = {};
	for (const [key, english] of Object.entries(en)) {
		const keys = byShape.get(shape(english));
		if (!keys) continue;
		// Several Orca keys with the same English: the translation most of them use.
		const votes = new Map<string, number>();
		for (const orcaKey of keys) {
			const translated = orcaTranslated[orcaKey];
			const text = translated === undefined ? null : carry(english, orcaEnglish[orcaKey], translated);
			if (text !== null) votes.set(text, (votes.get(text) ?? 0) + 1);
		}
		const best = [...votes].sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]))[0];
		if (best && best[0] !== english) out[key] = best[0];
	}
	return out;
}

function source(lang: UiLanguage, catalog: Catalog, orcaFile: string): string {
	const lines = Object.entries(catalog).map(([key, text]) => `\t${JSON.stringify(key)}: ${JSON.stringify(text)},`);
	return [
		"/**",
		` * ${lang} interface strings, generated by scripts/import-orca-locales.ts from Orca's`,
		` * src/renderer/src/i18n/locales/${orcaFile} (https://github.com/stablyai/orca, commit ${ORCA_LOCALES_COMMIT.slice(0, 8)},`,
		" * MIT, Copyright (c) 2026 Lovecast Inc.; THIRD_PARTY_NOTICES.txt). Only strings whose English matches Orca's;",
		" * every other key falls back to English (src/renderer/lib/i18n.tsx). Regenerate instead of editing by hand,",
		" * except the Momo-only keys in `regional-extra.ts`.",
		" */",
		`import { regionalExtra } from "./regional-extra";`,
		"",
		`export const ${lang.replace("-", "")}: Record<string, string> = {`,
		...lines,
		`\t...regionalExtra${/^\w+$/.test(lang) ? `.${lang}` : `[${JSON.stringify(lang)}]`},`,
		"};",
		"",
	].join("\n");
}

if (import.meta.main) {
	const orca = process.argv[2];
	if (!orca) throw new Error("usage: bun scripts/import-orca-locales.ts <orca checkout>");
	const dir = join(orca, "src/renderer/src/i18n/locales");
	const read = (file: string): Catalog => flatten(JSON.parse(readFileSync(join(dir, file), "utf8")));
	const orcaEnglish = read("en.json");
	const written: string[] = [];
	for (const lang of REGIONAL_UI_LANGUAGES) {
		const file = ORCA_LOCALE_FILES[lang];
		const catalog = regionalCatalog(orcaEnglish, read(file));
		const path = join(import.meta.dir, "../src/renderer/locales", `${lang}.ts`);
		writeFileSync(path, source(lang, catalog, file));
		written.push(path);
		console.log(`${lang}: ${Object.keys(catalog).length} of ${Object.keys(en).length} keys from ${file}`);
	}
	// The repository's formatting (quotes, wrapping), so a run with no change in the catalogs changes no file.
	const format = Bun.spawnSync(["bunx", "biome", "format", "--write", ...written], { stdout: "ignore" });
	if (format.exitCode !== 0) throw new Error(`biome format failed: ${format.stderr.toString()}`);
}
