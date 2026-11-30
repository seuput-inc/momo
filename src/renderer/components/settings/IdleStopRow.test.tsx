/**
 * Settings › Agent behavior › Stop idle agents after: Orca's choices (15 min to 24 hours, and Never), 30 minutes until
 * one is stored, a choice written as minutes (Never as 0), and a hand-edited value kept selectable.
 */

import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { I18nProvider } from "../../lib/i18n";
import { IdleStopRow } from "./IdleStopRow";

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
				<IdleStopRow />
			</I18nProvider>,
		);
	});
	await act(async () => {});
}

const select = () => document.querySelector("#setting-gui-idleStop select") as unknown as HTMLSelectElement | null;
const options = () =>
	[...(select()?.querySelectorAll("option") ?? [])].map(option => [option.getAttribute("value"), option.textContent]);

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

describe("IdleStopRow", () => {
	it("offers Orca's choices and shows 30 minutes until one is chosen", async () => {
		await mount();
		expect(document.body.textContent).toContain("Stop idle agents after");
		expect(options()).toEqual([
			["15", "15 minutes"],
			["30", "30 minutes"],
			["60", "1 hour"],
			["120", "2 hours"],
			["240", "4 hours"],
			["480", "8 hours"],
			["1440", "24 hours"],
			["0", "Never"],
		]);
		expect(select()?.value).toBe("30");
	});

	it("writes a choice as minutes, Never as 0", async () => {
		await mount();
		const field = select();
		if (!field) throw new Error("no select");
		for (const [value, minutes] of [
			["0", 0],
			["240", 240],
		] as const) {
			await act(async () => {
				// linkedom has no select.value setter; selecting the option is what a person's pick amounts to.
				const picked = [...field.querySelectorAll("option")].find(option => option.value === value);
				if (picked) picked.selected = true;
				field.dispatchEvent(new Event("change", { bubbles: true }));
			});
			expect(prefs.set).toHaveBeenLastCalledWith("idleStopMinutes", minutes);
		}
	});

	it("shows a stored choice and keeps a hand-edited one selectable", async () => {
		stored = { idleStopMinutes: 45 };
		await mount();
		expect(select()?.value).toBe("45");
		expect(options()[0]).toEqual(["45", "45 minutes"]);
	});
});
