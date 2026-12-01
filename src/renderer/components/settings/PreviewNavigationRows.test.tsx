/**
 * Settings' Preview home page and search engine rows: only an address main would keep is saved (an address typed
 * as in the address field, normalized), a custom search engine is stored only once its template is usable, and
 * Kagi is never offered.
 */
import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import { PREVIEW_HOME_PREF, PREVIEW_SEARCH_PREF } from "../../../shared/preview-search";
import { I18nProvider, translate } from "../../lib/i18n";
import { usePreviewNavigationStore } from "../../stores/preview-navigation";
import { PreviewHomePageRow, PreviewProfilesRow, PreviewSearchRow } from "./PreviewNavigationRows";

const { document, window, Event, HTMLElement, HTMLInputElement, HTMLSelectElement, Element, Node } =
	parseHTML("<html><body></body></html>");
Object.assign(globalThis as Record<string, unknown>, {
	document,
	window,
	Event,
	HTMLElement,
	HTMLInputElement,
	HTMLSelectElement,
	Element,
	Node,
	IS_REACT_ACT_ENVIRONMENT: true,
});

const prefs = new Map<string, unknown>();
const set = vi.fn(async (key: string, value: unknown) => {
	prefs.set(key, value);
});
Object.assign(window as unknown as Record<string, unknown>, {
	omp: { prefs: { get: async (key: string) => prefs.get(key), set, onChanged: () => () => undefined } },
});

let root: Root | null = null;

afterEach(async () => {
	await act(async () => {
		root?.unmount();
	});
	root = null;
	prefs.clear();
	set.mockClear();
	usePreviewNavigationStore.getState().reset();
	while (document.body.firstChild) document.body.removeChild(document.body.firstChild);
});

async function mount(row: "home" | "search"): Promise<void> {
	root = createRoot(document.body as unknown as Element);
	await act(async () => {
		root?.render(<I18nProvider>{row === "home" ? <PreviewHomePageRow /> : <PreviewSearchRow />}</I18nProvider>);
	});
	await act(async () => {
		await Promise.resolve();
	});
}

type Handlers = {
	onChange?: (event: object) => void;
	onBlur?: () => void;
	onKeyDown?: (event: object) => void;
};
/** linkedom fires no React synthetic events, so the test calls the field's own handlers. */
function reactProps(element: Element): Handlers {
	const record = element as unknown as Record<string, unknown>;
	const key = Object.getOwnPropertyNames(record).find(name => name.startsWith("__reactProps$"));
	return key ? (record[key] as Handlers) : {};
}
const field = () => document.querySelector("input") as unknown as HTMLInputElement;
const picker = () => document.querySelector("select") as unknown as HTMLSelectElement;

async function type(value: string): Promise<void> {
	const input = field();
	Object.getOwnPropertyDescriptor(Object.getPrototypeOf(input), "value")?.set?.call(input, value);
	await act(async () => reactProps(input as unknown as Element).onChange?.({ target: input, currentTarget: input }));
}
const blur = () => act(async () => reactProps(field() as unknown as Element).onBlur?.());
async function pick(value: string): Promise<void> {
	const select = picker();
	await act(async () =>
		reactProps(select as unknown as Element).onChange?.({ target: { value }, currentTarget: { value } }),
	);
}

describe("Preview home page row", () => {
	it("saves an address as the address field reads it and refuses words and other schemes", async () => {
		await mount("home");
		await type("example.com/start");
		await blur();
		expect(set).toHaveBeenCalledWith(PREVIEW_HOME_PREF, "https://example.com/start");
		expect(usePreviewNavigationStore.getState().home).toBe("https://example.com/start");
		for (const bad of [
			"javascript:alert(1)",
			"file:///etc/passwd",
			"just some words",
			`https://example.com/${"x".repeat(2100)}`,
		]) {
			set.mockClear();
			await type(bad);
			await blur();
			expect(set, bad).not.toHaveBeenCalled();
			expect(document.body.textContent).toContain(translate("settings.gui.previewHomeInvalid"));
		}
		await type("");
		await blur();
		expect(set).toHaveBeenCalledWith(PREVIEW_HOME_PREF, "");
		expect(usePreviewNavigationStore.getState().home).toBeNull();
	});

	it("shows a stored home page and ignores a stored value that is no address", async () => {
		prefs.set(PREVIEW_HOME_PREF, "http://localhost:3000/");
		await mount("home");
		expect(field().value).toBe("http://localhost:3000/");
		await act(async () => root?.unmount());
		usePreviewNavigationStore.getState().reset();
		prefs.set(PREVIEW_HOME_PREF, "javascript:alert(1)");
		await mount("home");
		expect(field().value).toBe("");
	});
});

describe("Preview search engine row", () => {
	it("offers Google, DuckDuckGo, Bing and a custom address, never Kagi", async () => {
		await mount("search");
		const options = [...picker().querySelectorAll("option")].map(option => option.getAttribute("value"));
		expect(options).toEqual(["google", "duckduckgo", "bing", "custom"]);
		expect(document.body.textContent).not.toMatch(/kagi/i);
		await pick("duckduckgo");
		expect(set).toHaveBeenCalledWith(PREVIEW_SEARCH_PREF, { engine: "duckduckgo" });
		expect(usePreviewNavigationStore.getState().search).toEqual({ engine: "duckduckgo" });
	});

	it("stores a custom engine only once its address is usable", async () => {
		await mount("search");
		await pick("custom");
		expect(set).not.toHaveBeenCalled();
		for (const bad of [
			"https://%s.example/",
			"https://s.example/?q=",
			"javascript:%s",
			"https://s.example/?q=%s&a=\tb",
		]) {
			await type(bad);
			await blur();
			expect(set, bad).not.toHaveBeenCalled();
			expect(document.body.textContent).toContain(translate("settings.gui.previewSearchTemplateInvalid"));
		}
		await type("https://s.example/find?q=%s");
		await blur();
		expect(set).toHaveBeenCalledWith(PREVIEW_SEARCH_PREF, {
			engine: "custom",
			template: "https://s.example/find?q=%s",
		});
		expect(usePreviewNavigationStore.getState().search.engine).toBe("custom");
	});
});

describe("Settings › Preview profiles", () => {
	const mountProfiles = async () => {
		root = createRoot(document.body as unknown as Element);
		await act(async () => {
			root?.render(
				<I18nProvider>
					<PreviewProfilesRow />
				</I18nProvider>,
			);
		});
	};

	it("offers the persistent profiles in this computer's own window, never on a paired page", async () => {
		await mountProfiles();
		expect(document.body.textContent).toContain(translate("settings.gui.previewProfiles"));
		expect(document.body.textContent).toContain(translate("settings.gui.previewProfilesManage"));
		await act(async () => root?.unmount());
		root = null;
		document.documentElement.dataset.platform = "web";
		try {
			await mountProfiles();
			expect(document.body.textContent).toBe("");
		} finally {
			delete document.documentElement.dataset.platform;
		}
	});
});
