/**
 * The page names the language it shows: `<html lang>` follows the UI language (the saved one, a switch, a paired
 * host's override), so the `:root:lang(ko)` reading rules in components.css (Hangul leading, word-boundary wrapping)
 * apply. The HTML entries ship `lang="en"`, and until this the Korean UI never matched them.
 */

import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import { I18nProvider, loadLocale, setLanguageOverride, useLang } from "./i18n";

const { document, window } = parseHTML('<html lang="en"><body></body></html>');
const store = new Map<string, string>();
Object.assign(globalThis as Record<string, unknown>, {
	document,
	window,
	IS_REACT_ACT_ENVIRONMENT: true,
	localStorage: {
		getItem: (key: string) => store.get(key) ?? null,
		setItem: (key: string, value: string) => store.set(key, value),
		removeItem: (key: string) => store.delete(key),
	},
});

let root: Root | null = null;
let switchTo: ((lang: "en" | "ko") => void) | null = null;

function Probe() {
	switchTo = useLang().setLang;
	return null;
}

async function mount(): Promise<void> {
	const host = document.createElement("div");
	document.body.append(host);
	root = createRoot(host as unknown as HTMLElement);
	await act(async () => {
		root?.render(
			<I18nProvider>
				<Probe />
			</I18nProvider>,
		);
	});
}

afterEach(async () => {
	await act(async () => root?.unmount());
	root = null;
	setLanguageOverride(null);
	store.clear();
	document.documentElement.lang = "en";
});

describe("<html lang>", () => {
	it("is the saved UI language from the first render", async () => {
		store.set("omp.lang", "ko");
		await loadLocale("ko");
		await mount();
		expect(document.documentElement.lang).toBe("ko");
	});

	it("follows a switch and a paired host's language override", async () => {
		store.set("omp.lang", "en");
		await Promise.all([loadLocale("en"), loadLocale("ko")]);
		await mount();
		expect(document.documentElement.lang).toBe("en");

		await act(async () => {
			switchTo?.("ko");
			await loadLocale("ko");
		});
		expect(document.documentElement.lang).toBe("ko");

		await act(async () => setLanguageOverride("en"));
		expect(document.documentElement.lang).toBe("en");
		await act(async () => setLanguageOverride(null));
		expect(document.documentElement.lang).toBe("ko");
	});
});
