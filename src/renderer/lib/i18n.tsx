import { createContext, type ReactNode, useCallback, useContext, useEffect, useMemo, useRef, useState } from "react";
import { fillText } from "../../shared/fill-text";
import {
	FULL_UI_LANGUAGES,
	isUiLanguagePreference,
	UI_LANGUAGE_SYSTEM,
	type UiLanguage,
	type UiLanguagePreference,
	uiLanguageFromLocales,
} from "../../shared/ui-language";
import { loadChunk } from "./chunk-load";

export type Locale = Record<string, string>;
export type Lang = UiLanguage;

/**
 * Each language is a chunk of its own (en ≈ 350 KB, ko ≈ 290 KB, a regional one ≈ 90 KB of strings), loaded on
 * first use: a page parses only the language it shows, and the first screen carries none of them. The entries
 * (main.tsx, the web page's web-boot.ts) load the current one before the first render, and a switch loads the next
 * one before it applies, so no text ever shows as its key.
 */
const LOCALES: Partial<Record<Lang, Locale>> = {};
const LOCALE_CHUNKS: Record<Lang, () => Promise<Locale>> = {
	en: () => import("../locales/en").then(module => module.en),
	ko: () => import("../locales/ko").then(module => module.ko),
	ja: () => import("../locales/ja").then(module => module.ja),
	"zh-CN": () => import("../locales/zh-CN").then(module => module.zhCN),
	"zh-TW": () => import("../locales/zh-TW").then(module => module.zhTW),
	de: () => import("../locales/de").then(module => module.de),
	es: () => import("../locales/es").then(module => module.es),
	fr: () => import("../locales/fr").then(module => module.fr),
	"pt-BR": () => import("../locales/pt-BR").then(module => module.ptBR),
	ru: () => import("../locales/ru").then(module => module.ru),
	tr: () => import("../locales/tr").then(module => module.tr),
};
const pendingLocales: Partial<Record<Lang, Promise<void>>> = {};

/** Whether `lang`'s dictionary holds every key; a regional one reads English for the rest. */
function fullLocale(lang: Lang): boolean {
	return (FULL_UI_LANGUAGES as readonly Lang[]).includes(lang);
}

/** A load that failed (twice: `loadChunk`) is forgotten, so the next use tries again instead of failing forever. */
function loadOne(lang: Lang): Promise<void> {
	if (LOCALES[lang]) return Promise.resolve();
	pendingLocales[lang] ??= loadChunk(LOCALE_CHUNKS[lang]).then(
		locale => {
			LOCALES[lang] = locale;
		},
		(error: unknown) => {
			delete pendingLocales[lang];
			throw error;
		},
	);
	return pendingLocales[lang];
}

/** `lang`'s strings, and English beside a regional dictionary so a key it lacks reads English, never the key. */
export function loadLocale(lang: Lang): Promise<void> {
	if (fullLocale(lang)) return loadOne(lang);
	return Promise.all([loadOne(lang), loadOne("en")]).then(() => undefined);
}

export function localeLoaded(lang: Lang): boolean {
	return LOCALES[lang] !== undefined && (fullLocale(lang) || LOCALES.en !== undefined);
}
const LANG_KEY = "omp.lang";

function readStoredPreference(): UiLanguagePreference | undefined {
	try {
		const stored = localStorage.getItem(LANG_KEY);
		return isUiLanguagePreference(stored) ? stored : undefined;
	} catch {
		return undefined;
	}
}

function storePreference(preference: UiLanguagePreference): void {
	try {
		localStorage.setItem(LANG_KEY, preference);
	} catch {
		/* ignore */
	}
}

/** The OS (browser) language list's UI language: the first one shipped in `navigator.languages`, else English. */
export function systemLanguage(): Lang {
	if (typeof navigator === "undefined") return "en";
	return uiLanguageFromLocales([...(navigator.languages ?? []), navigator.language]);
}

function resolvePreference(preference: UiLanguagePreference): Lang {
	return preference === UI_LANGUAGE_SYSTEM ? systemLanguage() : preference;
}

/**
 * A language shown without being saved (B16: the paired host's language while
 * one of its tabs is focused); null = the user's own. The provider re-renders
 * on a change, and `translate()` / `uiLocale()` read it on every call.
 */
let languageOverride: Lang | null = null;
/** The override last asked for, applied once its language has loaded. */
let requestedOverride: Lang | null = null;
const overrideListeners = new Set<(lang: Lang | null) => void>();

export function setLanguageOverride(lang: Lang | null): void {
	requestedOverride = lang;
	if (lang !== null && !localeLoaded(lang)) {
		// A chunk that fails leaves the language shown as it is (chunk-load.ts marks the build stale).
		loadLocale(lang).then(
			() => {
				if (requestedOverride === lang) setLanguageOverride(lang);
			},
			() => {},
		);
		return;
	}
	if (lang === languageOverride) return;
	languageOverride = lang;
	for (const listener of overrideListeners) listener(lang);
}

/** The user's own choice: the saved one, else following the system. */
function ownPreference(): UiLanguagePreference {
	return readStoredPreference() ?? UI_LANGUAGE_SYSTEM;
}

/** The user's own UI language: the saved one, else the system locale list's. */
function ownLanguage(): Lang {
	return resolvePreference(ownPreference());
}

export function getCurrentLanguage(): Lang {
	return languageOverride ?? ownLanguage();
}

function translateForLang(lang: Lang, key: string, params?: Record<string, string | number>): string {
	return fillText(LOCALES[lang]?.[key] ?? LOCALES.en?.[key] ?? key, params);
}

/**
 * Non-React translation for services/watchers (voice, notifications) that
 * cannot call the `useT` hook. Re-reads the persisted lang on every call so
 * runtime language switches apply without a subscription.
 */
export function translate(key: string, params?: Record<string, string | number>): string {
	return translateForLang(getCurrentLanguage(), key, params);
}

interface I18nContextValue {
	lang: Lang;
	/** The saved choice behind `lang` (`system` follows the OS language list). */
	preference: UiLanguagePreference;
	setLang: (preference: UiLanguagePreference) => void;
	t: (key: string, params?: Record<string, string | number>) => string;
}

const I18nContext = createContext<I18nContextValue | null>(null);

export function I18nProvider({ children }: { children: ReactNode }) {
	const [preference, setPreference] = useState<UiLanguagePreference>(ownPreference);
	const [system, setSystem] = useState<Lang>(systemLanguage);
	const [override, setOverride] = useState<Lang | null>(languageOverride);
	const lang = override ?? (preference === UI_LANGUAGE_SYSTEM ? system : preference);

	useEffect(() => {
		overrideListeners.add(setOverride);
		setOverride(languageOverride);
		return () => {
			overrideListeners.delete(setOverride);
		};
	}, []);
	// Screen readers, hyphenation, CJK glyph choice and the spellchecker read the page's language.
	useEffect(() => {
		document.documentElement.lang = lang;
	}, [lang]);
	const userSelected = useRef(false);
	/** The newest choice asked for, which applies once its strings are here; the OS language list is read then too. */
	const wanted = useRef(preference);
	/**
	 * Every change (a pick, the saved prefs answering, the OS language list changing) takes the next number, and only
	 * the newest one applies: a language whose chunk arrives after a newer change, or after the provider is gone,
	 * changes nothing (Antigravity cross-review B1).
	 */
	const requestSeq = useRef(0);
	const mounted = useRef(false);
	useEffect(() => {
		mounted.current = true;
		return () => {
			mounted.current = false;
		};
	}, []);
	/** The user's language changes once its strings are here (saved first, so `translate()` agrees). */
	const applyOwn = useCallback((next: UiLanguagePreference) => {
		wanted.current = next;
		const seq = ++requestSeq.current;
		const os = systemLanguage();
		loadLocale(next === UI_LANGUAGE_SYSTEM ? os : next).then(
			() => {
				if (!mounted.current || seq !== requestSeq.current) return;
				storePreference(next);
				setPreference(next);
				// System follows the OS language as it is now (unused, and not loaded, under a language picked).
				setSystem(os);
			},
			// A chunk that fails twice (loadChunk) leaves the language shown as it is: chunk-load.ts marks the build
			// stale, and the next change tries the chunk again.
			() => {},
		);
	}, []);
	// The OS language list changed: the newest choice applies again, so System follows once the new language's
	// strings are here, and a pick still loading is kept.
	useEffect(() => {
		const follow = () => applyOwn(wanted.current);
		window.addEventListener("languagechange", follow);
		return () => window.removeEventListener("languagechange", follow);
	}, [applyOwn]);

	useEffect(() => {
		const prefs = window.omp?.prefs;
		if (!prefs) return;
		const stored = readStoredPreference();
		let cancelled = false;
		void prefs
			.get("language")
			.then(value => {
				if (cancelled || userSelected.current) return;
				if (isUiLanguagePreference(value)) {
					applyOwn(value);
				} else if (stored) {
					void prefs.set("language", stored).catch(() => {});
				}
			})
			.catch(() => {});
		return () => {
			cancelled = true;
		};
	}, [applyOwn]);

	const setLang = useCallback(
		(next: UiLanguagePreference) => {
			userSelected.current = true;
			applyOwn(next);
			void window.omp?.prefs?.set("language", next).catch(() => {});
		},
		[applyOwn],
	);

	const t = useCallback(
		(key: string, params?: Record<string, string | number>): string => translateForLang(lang, key, params),
		[lang],
	);

	const value = useMemo(() => ({ lang, preference, setLang, t }), [lang, preference, setLang, t]);

	return <I18nContext.Provider value={value}>{children}</I18nContext.Provider>;
}

export function useT(): (key: string, params?: Record<string, string | number>) => string {
	const ctx = useContext(I18nContext);
	if (!ctx) throw new Error("useT must be used within I18nProvider");
	return ctx.t;
}

/**
 * The UI language for a value cached from {@link translate} (a label a hook keeps in state): the provider's while one
 * is mounted, so a switch re-renders the caller; outside one, the current language.
 */
export function useCurrentLang(): Lang {
	return useContext(I18nContext)?.lang ?? getCurrentLanguage();
}

export function useLang(): {
	lang: Lang;
	preference: UiLanguagePreference;
	setLang: (preference: UiLanguagePreference) => void;
} {
	const ctx = useContext(I18nContext);
	if (!ctx) throw new Error("useLang must be used within I18nProvider");
	return { lang: ctx.lang, preference: ctx.preference, setLang: ctx.setLang };
}
