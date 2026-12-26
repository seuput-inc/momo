/** Gain's project filter: a project that saved nothing empties the section but keeps the way back to the others. */

import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, expect, it, vi } from "vitest";
import type { GainData } from "../../../shared/stats-types";
import { I18nProvider } from "../../lib/i18n";
import { en } from "../../locales/en";
import { GainRoute } from "./GainRoute";

vi.mock("../common/ChartCanvas", () => ({ ChartCanvas: () => null }));

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis as Record<string, unknown>, {
	document,
	window,
	Event,
	HTMLElement,
	Element,
	Node,
	IS_REACT_ACT_ENVIRONMENT: true,
	getComputedStyle: () => ({ getPropertyValue: () => "" }),
});

const totals = (savedTokens: number) =>
	({
		savedTokens,
		savedBytes: savedTokens * 4,
		hits: savedTokens ? 3 : 0,
		reductionPercent: 40,
	}) as GainData["overall"];

const fetch = vi.fn(async (_path: string, params?: Record<string, string>) => ({
	overall: totals(params?.project === "idle" ? 0 : 9_000),
	bySource: {},
	timeSeries: [],
	project: params?.project ?? null,
	projects: params?.project ? [params.project] : ["busy", "idle"],
}));

let root: Root;

afterEach(async () => {
	await act(async () => root.unmount());
	while (document.body.firstChild) document.body.removeChild(document.body.firstChild);
});

it("keeps every project in the filter while the chosen one has nothing to show", async () => {
	Object.assign(window, { omp: { stats: { fetch } }, setTimeout, clearTimeout, setInterval, clearInterval });
	const container = document.createElement("div");
	document.body.appendChild(container);
	root = createRoot(container as unknown as globalThis.Element);
	await act(async () => {
		root.render(
			<I18nProvider>
				<GainRoute range="30d" />
			</I18nProvider>,
		);
	});
	const select = () => container.querySelector("select");
	const options = () => [...(select()?.querySelectorAll("option") ?? [])].map(option => option.textContent);
	expect(options()).toEqual([en["stats.gain.allProjects"], "busy", "idle"]);
	expect(container.textContent).toContain("9.0k");

	await act(async () => {
		const element = select() as unknown as HTMLSelectElement;
		Object.defineProperty(element, "value", { configurable: true, value: "idle" });
		element.dispatchEvent(new Event("change", { bubbles: true }) as unknown as globalThis.Event);
	});
	expect(fetch).toHaveBeenLastCalledWith(expect.anything(), { project: "idle", range: "30d" }, undefined);
	expect(container.textContent).toContain(en["stats.emptyRange"]);
	expect(options()).toEqual([en["stats.gain.allProjects"], "busy", "idle"]);
});
