/**
 * The UI language live in a window: System follows the OS language list (and its changes), a pick in Settings ›
 * General › Language (UiLanguageRow) switches every string at once and is saved, a regional dictionary's missing key reads English
 * and never the key (not even while the new language's strings load), `<html lang>` follows, Korean is as it was,
 * and a paired phone's page picks its own language through its device prefs while a host's tab may show the host's.
 */

import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { isDeviceLocalPref } from "../../shared/device-prefs";
import { type UiLanguagePreference, uiLanguageFromLocales } from "../../shared/ui-language";
import { UiLanguageRow } from "../components/settings/UiLanguageRow";
import { de } from "../locales/de";
import { en } from "../locales/en";
import { ja } from "../locales/ja";
import { setWebRuntime } from "../web/runtime";
import {
	getCurrentLanguage,
	I18nProvider,
	type Lang,
	loadLocale,
	setLanguageOverride,
	translate,
	useLang,
} from "./i18n";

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
const prefs = {
	get: vi.fn(async (key?: string): Promise<unknown> => (key ? stored[key] : undefined)),
	set: vi.fn(async (key: string, value: unknown): Promise<void> => {
		stored[key] = value;
	}),
};

/** Every other `window.omp` call the section's rows make answers nothing. */
function quiet(): unknown {
	return new Proxy(() => Promise.resolve(undefined), {
		get: (_target, key) => (key === "then" ? undefined : quiet()),
	});
}
Object.assign(window as unknown as Record<string, unknown>, {
	omp: new Proxy({ prefs } as Record<string, unknown>, { get: (target, key: string) => target[key] ?? quiet() }),
});

let root: Root | undefined;
let shown: ReturnType<typeof useLang> | undefined;

function Probe() {
	shown = useLang();
	return null;
}

/** Lets the language's chunk (a real dynamic import) finish loading, then the provider's switch render. */
async function settle(lang?: Lang): Promise<void> {
	if (lang) await act(async () => loadLocale(lang));
	for (let i = 0; i < 5; i++) await act(async () => {});
}

async function mount(): Promise<void> {
	root = createRoot(document.body as unknown as globalThis.Element);
	await act(async () => {
		root?.render(
			<I18nProvider>
				<Probe />
				<UiLanguageRow />
			</I18nProvider>,
		);
	});
	await settle();
}

const select = () => document.querySelector("#setting-gui-language select") as HTMLSelectElement;
const rowLabel = () => document.querySelector("#setting-gui-language label")?.textContent?.trim();
const optionLabel = (value: string) =>
	[...select().querySelectorAll("option")].find(option => option.value === value)?.textContent;

async function choose(value: UiLanguagePreference): Promise<void> {
	await act(async () => {
		// linkedom has no select.value setter; selecting the option is what a user's pick amounts to.
		const picked = [...select().querySelectorAll("option")].find(option => option.value === value);
		if (picked) picked.selected = true;
		select().dispatchEvent(new Event("change", { bubbles: true }));
	});
	await settle(value === "system" ? uiLanguageFromLocales(osLanguages) : value);
}

async function osSwitchesTo(languages: string[]): Promise<void> {
	osLanguages = languages;
	await act(async () => {
		window.dispatchEvent(new Event("languagechange"));
	});
	await settle(uiLanguageFromLocales(languages));
}

/** Text nodes that look like a dictionary key (`settings.gui.language`) instead of words. */
function rawKeys(): string[] {
	const keys = new Set(Object.keys(en));
	return [...document.body.querySelectorAll("*")]
		.flatMap(element =>
			[...element.childNodes].filter(node => node.nodeType === 3).map(node => node.textContent ?? ""),
		)
		.map(text => text.trim())
		.filter(text => keys.has(text));
}

beforeEach(() => {
	storage.clear();
	stored = {};
	osLanguages = ["en-US"];
	prefs.get.mockClear();
	prefs.set.mockClear();
});

afterEach(async () => {
	await act(async () => root?.unmount());
	root = undefined;
	document.body.innerHTML = "";
	setLanguageOverride(null);
	setWebRuntime(null as never);
});

describe("System follows the OS language list", () => {
	it("shows German for a German OS, names it in the System choice and sets <html lang>", async () => {
		await mount();
		await osSwitchesTo(["de-DE", "en-US"]);
		expect(shown?.preference).toBe("system");
		expect(shown?.lang).toBe("de");
		expect(rowLabel()).toBe("Sprache");
		expect(optionLabel("system")).toBe("Systemsprache (Deutsch)");
		expect(select().value).toBe("system");
		expect(document.documentElement.getAttribute("lang")).toBe("de");
		expect(translate("titlebar.toggleSidebar")).toBe("Seitenleiste ein-/ausblenden");
		expect(rawKeys()).toEqual([]);
	});

	it("follows the OS to Traditional Chinese (zh-HK) and back to Korean, English for an unknown one", async () => {
		await mount();
		await osSwitchesTo(["zh-HK"]);
		expect(shown?.lang).toBe("zh-TW");
		expect(rowLabel()).toBe("語言");
		expect(translate("chat.history.failed")).toBe("無法載入較早的訊息。");
		expect(translate("markdown.localLinkFailed", { url: "/專案/說明.md" })).toBe("無法開啟 /專案/說明.md");
		await osSwitchesTo(["ko-KR"]);
		expect(shown?.lang).toBe("ko");
		expect(rowLabel()).toBe("언어");
		await osSwitchesTo(["xx-YY", "it-IT"]);
		expect(shown?.lang).toBe("en");
		expect(rowLabel()).toBe("Language");
		expect(document.documentElement.getAttribute("lang")).toBe("en");
	});
});

describe("Settings › General › Language", () => {
	it("lists System, then every language in its own name and script", async () => {
		await mount();
		await osSwitchesTo(["en-US"]);
		const options = [...select().querySelectorAll("option")].map(option => [
			option.value,
			option.textContent,
			option.getAttribute("lang"),
		]);
		expect(options[0]).toEqual(["system", "System (English)", null]);
		expect(options.slice(1)).toEqual([
			["en", "English", "en"],
			["ko", "한국어", "ko"],
			["ja", "日本語", "ja"],
			["zh-CN", "简体中文", "zh-CN"],
			["zh-TW", "繁體中文", "zh-TW"],
			["de", "Deutsch", "de"],
			["es", "Español", "es"],
			["fr", "Français", "fr"],
			["pt-BR", "Português (Brasil)", "pt-BR"],
			["ru", "Русский", "ru"],
			["tr", "Türkçe", "tr"],
		]);
	});

	it("switches to Japanese at once, saves the pick, and a key Japanese lacks reads English", async () => {
		await mount();
		await osSwitchesTo(["en-US"]);
		await choose("ja");
		expect(shown?.lang).toBe("ja");
		expect(shown?.preference).toBe("ja");
		expect(rowLabel()).toBe(ja["settings.gui.language"]);
		expect(prefs.set).toHaveBeenCalledWith("language", "ja");
		expect(storage.get("omp.lang")).toBe("ja");
		expect(document.documentElement.getAttribute("lang")).toBe("ja");
		// A Japanese folder name in Japanese word order.
		expect(translate("workspaceDirs.removeFor", { folder: "~/書類/プロジェクト" })).toBe(
			"~/書類/プロジェクト を削除",
		);
		// Japanese has no string for this one: English, not the key.
		expect(ja["settings.gui.notifyTest"]).toBeUndefined();
		expect(translate("settings.gui.notifyTest")).toBe(en["settings.gui.notifyTest"]);
		expect(rawKeys()).toEqual([]);
	});

	it("switches to German with its long labels and to Korean exactly as before", async () => {
		await mount();
		await osSwitchesTo(["en-US"]);
		await choose("de");
		expect(rowLabel()).toBe(de["settings.gui.language"]);
		expect(rawKeys()).toEqual([]);
		await choose("ko");
		expect(shown?.lang).toBe("ko");
		expect(rowLabel()).toBe("언어");
		expect(optionLabel("system")).toBe("시스템 설정 (English)");
		expect(translate("common.cancel")).toBe("취소");
		expect(prefs.set).toHaveBeenLastCalledWith("language", "ko");
		expect(rawKeys()).toEqual([]);
	});

	it("goes back to following the OS when System is picked", async () => {
		storage.set("omp.lang", "fr");
		await mount();
		expect(shown?.preference).toBe("fr");
		osLanguages = ["ja-JP"];
		await choose("system");
		expect(prefs.set).toHaveBeenLastCalledWith("language", "system");
		expect(storage.get("omp.lang")).toBe("system");
		expect(shown?.lang).toBe("ja");
		expect(getCurrentLanguage()).toBe("ja");
	});

	it("keeps the saved choice the prefs hold over the window's own storage", async () => {
		stored.language = "tr";
		await mount();
		await settle("tr");
		expect(shown?.preference).toBe("tr");
		expect(rowLabel()).toBe("Dil");
	});
});

describe("on a paired phone's page", () => {
	it("picks the page's own language through its device prefs, and shows a focused host's language meanwhile", async () => {
		setWebRuntime({
			host: {} as never,
			connectionState: () => "open",
			onConnectionState: () => () => {},
			linkAnswered: async () => {},
			features: () => null,
			grants: () => null,
			emitMenuAction: () => {},
			onResynced: () => () => {},
			reload: () => {},
			requestNotifications: async () => "granted" as const,
		});
		// The page's shim keeps `language` in the device's own record (web/shim.ts), never the desktop's prefs.
		expect(isDeviceLocalPref("language")).toBe(true);
		await mount();
		await choose("zh-TW");
		expect(prefs.set).toHaveBeenCalledWith("language", "zh-TW");
		expect(rowLabel()).toBe("語言");
		// A host's tab in focus shows the host's language without saving it.
		await act(async () => setLanguageOverride("de"));
		await settle();
		expect(shown?.lang).toBe("de");
		expect(rowLabel()).toBe("Sprache");
		expect(shown?.preference).toBe("zh-TW");
		await act(async () => setLanguageOverride(null));
		await settle();
		expect(rowLabel()).toBe("語言");
	});
});

describe("loading a language", () => {
	it("loads English beside a regional dictionary, and Korean alone", async () => {
		vi.resetModules();
		const fresh = await import("./i18n");
		expect(fresh.localeLoaded("ja")).toBe(false);
		await fresh.loadLocale("ja");
		expect(fresh.localeLoaded("ja")).toBe(true);
		expect(fresh.localeLoaded("en")).toBe(true);
		vi.resetModules();
		const korean = await import("./i18n");
		await korean.loadLocale("ko");
		expect(korean.localeLoaded("ko")).toBe(true);
		expect(korean.localeLoaded("en")).toBe(false);
	});

	it("keeps showing the current language until the next one's strings are here", async () => {
		await mount();
		await osSwitchesTo(["en-US"]);
		await loadLocale("en");
		await act(async () => {
			const picked = [...select().querySelectorAll("option")].find(option => option.value === "ru");
			if (picked) picked.selected = true;
			select().dispatchEvent(new Event("change", { bubbles: true }));
		});
		// Same tick: still English, never a key.
		expect(rawKeys()).toEqual([]);
		await settle("ru");
		expect(rowLabel()).toBe("Язык");
		expect(rawKeys()).toEqual([]);
	});
});
