/**
 * Settings › Agent behavior › Preview Memory Saver: on with 4 hours until changed, the hours row only while it is on,
 * and typed hours kept within 1..168.
 */

import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { I18nProvider } from "../../lib/i18n";
import { PreviewMemorySaverRows } from "./PreviewMemorySaverRows";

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

let stored: Record<string, unknown> = {};
const prefs = {
	get: vi.fn(async (key?: string): Promise<unknown> => (key ? stored[key] : undefined)),
	set: vi.fn(async (key: string, value: unknown): Promise<void> => {
		stored[key] = value;
	}),
};
Object.assign(window as unknown as Record<string, unknown>, { omp: { prefs } });

let root: Root | undefined;

async function mount(): Promise<void> {
	root = createRoot(document.body as unknown as globalThis.Element);
	await act(async () => {
		root?.render(
			<I18nProvider>
				<PreviewMemorySaverRows />
			</I18nProvider>,
		);
	});
	await act(async () => {});
}

const toggle = () =>
	document.querySelector('#setting-gui-previewMemorySaver [role="switch"]') as unknown as HTMLElement | null;
const hours = () =>
	document.querySelector("#setting-gui-previewMemorySaverHours input") as unknown as HTMLInputElement | null;

/** Type `value` into the hours field and leave it, through the field's own React handlers (linkedom fires no change). */
async function type(value: string): Promise<void> {
	const field = hours() as unknown as Record<string, unknown> | null;
	if (!field) throw new Error("no hours field");
	const props = () => {
		const key = Object.getOwnPropertyNames(field).find(name => name.startsWith("__reactProps$"));
		return field[key ?? ""] as { onChange?: (event: object) => void; onBlur?: (event: object) => void };
	};
	await act(async () => props().onChange?.({ target: { value }, currentTarget: { value } }));
	await act(async () => props().onBlur?.({ target: field, currentTarget: field }));
}

beforeEach(() => {
	stored = {};
	prefs.get.mockClear();
	prefs.set.mockClear();
});

afterEach(async () => {
	await act(async () => root?.unmount());
	root = undefined;
	document.body.innerHTML = "";
});

describe("PreviewMemorySaverRows", () => {
	it("is on with 4 hours until changed, and hides the hours while off", async () => {
		await mount();
		expect(toggle()?.getAttribute("aria-checked")).toBe("true");
		expect(hours()?.value).toBe("4");
		await act(async () => toggle()?.click());
		expect(prefs.set).toHaveBeenCalledWith("previewMemorySaver", false);
		expect(hours()).toBeNull();
	});

	it("keeps typed hours within 1..168", async () => {
		await mount();
		await type("500");
		expect(prefs.set).toHaveBeenLastCalledWith("previewMemorySaverHours", 168);
		await type("0");
		expect(prefs.set).toHaveBeenLastCalledWith("previewMemorySaverHours", 1);
		await type("12");
		expect(prefs.set).toHaveBeenLastCalledWith("previewMemorySaverHours", 12);
	});

	it("shows stored hours", async () => {
		stored = { previewMemorySaverHours: 24 };
		await mount();
		expect(hours()?.value).toBe("24");
	});
});
