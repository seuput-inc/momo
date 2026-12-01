/**
 * A language whose strings arrive late never wins over a newer choice (Antigravity cross-review B1): a pick, a System
 * pick, the OS language list changing and the saved prefs answering all start a load, and only the newest one applies
 * to the UI, `<html lang>` and the window's saved choice. A load that finishes after the provider is gone changes
 * nothing, and one that fails keeps the language on screen instead of rejecting unhandled.
 *
 * Each dictionary here is a small stand-in held behind a gate the test opens, so the order the chunks arrive in is the
 * test's to choose.
 */

import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { UiLanguagePreference } from "../../shared/ui-language";

const gates = vi.hoisted(() => {
	type Gate = { promise: Promise<void>; open: () => void; fail: () => void };
	const held = new Map<string, Gate>();
	return {
		/** The next load of `lang`'s chunk waits until the test opens (or fails) it. */
		hold(lang: string): Gate {
			let open = () => {};
			let fail = () => {};
			const promise = new Promise<void>((resolve, reject) => {
				open = resolve;
				fail = () => reject(new Error("Failed to fetch dynamically imported module"));
			});
			const gate = { promise, open, fail };
			held.set(lang, gate);
			return gate;
		},
		async pass(lang: string): Promise<void> {
			const gate = held.get(lang);
			held.delete(lang);
			if (gate) await gate.promise;
		},
		clear: () => held.clear(),
	};
});

// Vitest keeps a mocked module's first result across `vi.resetModules`, so the gate sits in the chunk loader: each
// stand-in dictionary names its language, and its load waits for that language's gate.
vi.mock("./chunk-load", () => ({
	loadChunk: async (load: () => Promise<Record<string, string>>) => {
		const locale = await load();
		await gates.pass(locale["x.lang"] ?? "");
		return locale;
	},
}));
vi.mock("../locales/en", () => ({ en: { "x.lang": "en", "x.word": "word" } }));
vi.mock("../locales/ko", () => ({ ko: { "x.lang": "ko", "x.word": "단어" } }));
vi.mock("../locales/ja", () => ({ ja: { "x.lang": "ja", "x.word": "言葉" } }));
vi.mock("../locales/de", () => ({ de: { "x.lang": "de", "x.word": "Wort" } }));

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis as Record<string, unknown>, {
	document,
	window,
	Event,
	HTMLElement,
	Element,
	Node,
	IS_REACT_ACT_ENVIRONMENT: true,
});

const storage = new Map<string, string>();
Object.assign(globalThis as Record<string, unknown>, {
	localStorage: {
		getItem: (key: string) => storage.get(key) ?? null,
		setItem: (key: string, value: string) => void storage.set(key, String(value)),
		removeItem: (key: string) => void storage.delete(key),
	},
});

let osLanguages = ["en-US"];
Object.defineProperty(navigator, "languages", { configurable: true, get: () => osLanguages });
Object.defineProperty(navigator, "language", { configurable: true, get: () => osLanguages[0] });

let stored: Record<string, unknown> = {};
let prefsAnswer: Promise<void> = Promise.resolve();
const prefs = {
	get: vi.fn(async (key?: string): Promise<unknown> => {
		await prefsAnswer;
		return key ? stored[key] : undefined;
	}),
	set: vi.fn(async (key: string, value: unknown): Promise<void> => {
		stored[key] = value;
	}),
};
Object.assign(window as unknown as Record<string, unknown>, { omp: { prefs } });

type I18n = typeof import("./i18n");
let i18n: I18n;
let root: Root | undefined;
let shown: ReturnType<I18n["useLang"]> | undefined;
let word: string | undefined;

function Probe() {
	shown = i18n.useLang();
	word = i18n.useT()("x.word");
	return null;
}

const flush = async () => {
	for (let i = 0; i < 5; i++) await act(async () => {});
};

/** A fresh module (no dictionary loaded yet), with the current language's strings loaded as the entries do. */
async function mount(): Promise<void> {
	vi.resetModules();
	i18n = await import("./i18n");
	await i18n.loadLocale(i18n.getCurrentLanguage());
	root = createRoot(document.body as unknown as globalThis.Element);
	await act(async () => {
		root?.render(
			<i18n.I18nProvider>
				<Probe />
			</i18n.I18nProvider>,
		);
	});
	await flush();
}

async function pick(next: UiLanguagePreference): Promise<void> {
	await act(async () => shown?.setLang(next));
}

async function osSwitchesTo(languages: string[]): Promise<void> {
	osLanguages = languages;
	await act(async () => {
		window.dispatchEvent(new Event("languagechange"));
	});
}

async function open(gate: { open: () => void }): Promise<void> {
	gate.open();
	await flush();
}

function expectShown(lang: string, preference: UiLanguagePreference = lang as UiLanguagePreference): void {
	expect(shown?.lang).toBe(lang);
	expect(shown?.preference).toBe(preference);
	expect(document.documentElement.getAttribute("lang")).toBe(lang);
	expect(storage.get("omp.lang") ?? "system").toBe(preference);
}

beforeEach(() => {
	storage.clear();
	storage.set("omp.lang", "en");
	stored = {};
	prefsAnswer = Promise.resolve();
	osLanguages = ["en-US"];
	gates.clear();
	shown = undefined;
	word = undefined;
	document.documentElement.removeAttribute("lang");
});

afterEach(async () => {
	await act(async () => root?.unmount());
	root = undefined;
});

describe("a language that loads late never overrides a newer choice", () => {
	it("Japanese still loading, then English: English stays when Japanese arrives", async () => {
		await mount();
		const ja = gates.hold("ja");
		await pick("ja");
		await pick("en");
		await flush();
		expectShown("en");
		await open(ja);
		expectShown("en");
		expect(word).toBe("word");
	});

	it("Japanese still loading, then German: German stays when Japanese arrives after it", async () => {
		await mount();
		const ja = gates.hold("ja");
		const de = gates.hold("de");
		await pick("ja");
		await pick("de");
		await open(de);
		expectShown("de");
		await open(ja);
		expectShown("de");
		expect(word).toBe("Wort");
	});

	it("System, then the OS language changing, then Korean picked: Korean stays when both arrive", async () => {
		await mount();
		osLanguages = ["ja-JP"];
		const ja = gates.hold("ja");
		const de = gates.hold("de");
		await pick("system");
		await osSwitchesTo(["de-DE"]);
		await pick("ko");
		await flush();
		expectShown("ko");
		await open(de);
		await open(ja);
		expectShown("ko");
		expect(word).toBe("단어");
	});

	it("System picked while the OS changes before the first language arrives: the newer OS language shows", async () => {
		await mount();
		osLanguages = ["ja-JP"];
		const ja = gates.hold("ja");
		await pick("system");
		await osSwitchesTo(["en-US"]);
		await flush();
		expectShown("en", "system");
		await open(ja);
		expectShown("en", "system");
	});

	it("the OS goes German then English under System: English stays when German arrives", async () => {
		storage.delete("omp.lang");
		await mount();
		const de = gates.hold("de");
		await osSwitchesTo(["de-DE", "en-US"]);
		await osSwitchesTo(["en-US"]);
		await flush();
		await open(de);
		expect(shown?.lang).toBe("en");
		expect(document.documentElement.getAttribute("lang")).toBe("en");
	});

	it("a pick still loading survives the OS language changing meanwhile", async () => {
		await mount();
		const ja = gates.hold("ja");
		const de = gates.hold("de");
		await pick("ja");
		await osSwitchesTo(["de-DE"]);
		await open(de);
		await open(ja);
		expectShown("ja");
		expect(word).toBe("言葉");
	});

	it("the saved prefs answering with Japanese never overrides a pick made while it loads", async () => {
		stored.language = "ja";
		const ja = gates.hold("ja");
		await mount();
		await pick("ko");
		await flush();
		await open(ja);
		expectShown("ko");
	});
});

describe("a load that ends after the provider, or fails", () => {
	it("changes nothing once the provider has unmounted", async () => {
		await mount();
		const ja = gates.hold("ja");
		await pick("ja");
		const before = shown;
		await act(async () => root?.unmount());
		root = undefined;
		await open(ja);
		expect(shown).toBe(before);
		expect(document.documentElement.getAttribute("lang")).toBe("en");
		expect(storage.get("omp.lang")).toBe("en");
	});

	it("keeps the language on screen when the next one's chunk fails, and a later pick still works", async () => {
		await mount();
		const ja = gates.hold("ja");
		await pick("ja");
		ja.fail();
		await flush();
		expectShown("en");
		expect(word).toBe("word");
		await pick("ja");
		await flush();
		expectShown("ja");
		expect(word).toBe("言葉");
	});

	it("a failed override load rejects nothing and leaves the override as it was", async () => {
		await mount();
		const de = gates.hold("de");
		await act(async () => i18n.setLanguageOverride("de"));
		de.fail();
		await flush();
		expect(shown?.lang).toBe("en");
	});
});
