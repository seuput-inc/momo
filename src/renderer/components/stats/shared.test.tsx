import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { renderToStaticMarkup } from "react-dom/server";
import { afterEach, describe, expect, it, vi } from "vitest";
import { I18nProvider } from "../../lib/i18n";
import { en } from "../../locales/en";
import { ko } from "../../locales/ko";
import { MetricCard, MetricGrid, RouteFrame, ShareList, StatsPageContext } from "./shared";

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

let container: HTMLElement;
let root: Root;
const realLocalStorage = (globalThis as Record<string, unknown>).localStorage;

afterEach(async () => {
	await act(async () => root?.unmount());
	container?.remove();
	(globalThis as Record<string, unknown>).localStorage = realLocalStorage;
});

describe("RouteFrame", () => {
	it("headlines a coded stats failure with its Korean sentence and keeps the raw text as detail", async () => {
		(globalThis as Record<string, unknown>).localStorage = {
			getItem: (key: string) => (key === "omp.lang" ? "ko" : null),
			setItem: () => {},
		};
		container = document.createElement("div") as unknown as HTMLElement;
		document.body.appendChild(container as never);
		root = createRoot(container as unknown as Element);
		// The shape main's stats:fetch handler hands back after StatsClient throws a coded error.
		const error = "[stats_api_error] Stats API error: 500 Internal Server Error";
		await act(async () => {
			root.render(
				<I18nProvider>
					<RouteFrame query={{ data: null, error, isLoading: false, serverDown: false, refetch: () => {} }}>
						<p>rows</p>
					</RouteFrame>
				</I18nProvider>,
			);
		});

		const alert = container.querySelector('[role="alert"]');
		expect(alert?.textContent).toBe(ko["ipcError.stats_api_error"]);
		expect(container.textContent).toContain("Stats API error: 500 Internal Server Error");
		expect(container.textContent).not.toContain("[stats_api_error]");
		expect(container.textContent).not.toContain(ko["stats.unavailable"]);
	});

	it("offers the widest range where the chosen one is empty, and nothing where it is already chosen", async () => {
		container = document.createElement("div") as unknown as HTMLElement;
		document.body.appendChild(container as never);
		root = createRoot(container as unknown as Element);
		const widen = vi.fn();
		const show = (page: { widen?: () => void }) =>
			act(async () => {
				root.render(
					<I18nProvider>
						<StatsPageContext value={page}>
							<RouteFrame
								empty
								query={{ data: {}, error: null, isLoading: false, serverDown: false, refetch: () => {} }}
							>
								<p>rows</p>
							</RouteFrame>
						</StatsPageContext>
					</I18nProvider>,
				);
			});
		await show({ widen });
		expect(container.textContent).not.toContain("rows");
		const button = container.querySelector("button");
		expect(button?.textContent).toBe(en["stats.showAllTime"]);
		await act(async () => button?.click());
		expect(widen).toHaveBeenCalledOnce();
		await show({});
		expect(container.querySelector("button")).toBeNull();
	});
});

describe("MetricGrid", () => {
	const strip = (count: number) => {
		const { document: doc } = parseHTML(
			renderToStaticMarkup(
				<MetricGrid>
					{Array.from({ length: count }, (_, index) => (
						<MetricCard key={index} label={`Figure ${index}`} sub="You 12 · Assistant 14" value="26" />
					))}
					{false}
				</MetricGrid>,
			),
		);
		return doc.querySelector(".omp-metric-grid");
	};

	it("wraps a figure's detail line instead of clipping it", () => {
		const sub = [...(strip(1)?.querySelectorAll("span") ?? [])].find(
			node => node.textContent === "You 12 · Assistant 14",
		);
		expect(sub).toBeDefined();
		expect(sub?.className).not.toContain("truncate");
	});

	it.each([
		// count, columns in the middle width and on one row, and the last figure's span at each width
		[3, 3, 3, [2, 1, 1]],
		[4, 2, 4, [1, 1, 1]],
		[5, 3, 5, [2, 2, 1]],
		[6, 3, 6, [1, 1, 1]],
		[7, 4, 4, [2, 2, 2]],
	])("lays %i figures out with no empty cell at any width", (count, middle, wide, [narrow, mid, one]) => {
		const style = strip(count)?.getAttribute("style") ?? "";
		expect(style).toContain(`--middle:${middle};--wide:${wide};`);
		expect(style).toContain(`--last-narrow:${narrow};--last-middle:${mid};--last-wide:${one}`);
	});
});

describe("ShareList", () => {
	it("shows each row's share of the whole, and a tiny one as under 1% instead of 0%", () => {
		const { document: doc } = parseHTML(
			renderToStaticMarkup(
				<ShareList
					rows={[
						{ key: "a", name: "read", value: 995, text: "995" },
						{ key: "b", name: "edit", value: 5, text: "5" },
					]}
					total={1000}
				/>,
			),
		);
		expect([...doc.querySelectorAll("[data-share-row]")].map(row => row.textContent)).toEqual([
			"read995100%",
			"edit5<1%",
		]);
	});
});
