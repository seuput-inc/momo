import { Chart, DomPlatform } from "chart.js";
import { parseHTML } from "linkedom";
import { act, StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import { I18nProvider } from "../../lib/i18n";
import { ChartCanvas, type ChartCanvasProps } from "./ChartCanvas";

const { document, window } = parseHTML("<html><body></body></html>");
Object.assign(globalThis, { document, window, IS_REACT_ACT_ENVIRONMENT: true });

it("retains series on updates, replaces the chart on a type change and releases its canvas", async () => {
	// Keep Chart.js's real registry, dataset identity and lifecycle. Linkedom has no drawing context.
	vi.spyOn(DomPlatform.prototype, "acquireContext").mockImplementation(
		canvas =>
			({
				canvas,
				save() {},
				restore() {},
				clearRect() {},
				resetTransform() {},
				setTransform() {},
			}) as unknown as CanvasRenderingContext2D,
	);
	vi.spyOn(DomPlatform.prototype, "releaseContext").mockReturnValue(true);
	const update = vi.spyOn(Chart.prototype, "update").mockImplementation(() => {});
	const root = createRoot(document.body);
	const render = (type: ChartCanvasProps["type"], value: number) =>
		act(async () => {
			root.render(
				<StrictMode>
					<I18nProvider>
						<ChartCanvas
							type={type}
							title="Build times"
							data={{
								labels: [String(value)],
								datasets: [
									{ label: "a", data: [value] },
									{ label: "a", data: [0] },
								],
							}}
							options={{ animation: false, events: [], responsive: false, devicePixelRatio: 1 }}
						/>
					</I18nProvider>
				</StrictMode>,
			);
		});
	try {
		await render("bar", 1);
		const canvas = document.querySelector<HTMLCanvasElement>('canvas[role="img"][aria-label="Build times"]');
		if (!canvas) throw new Error("missing chart");
		const chart = Chart.getChart(canvas);
		if (!chart) throw new Error("chart was not created");
		const [a, b] = chart.data.datasets;
		chart.setDatasetVisibility(0, false);
		update.mockClear();
		await render("bar", 2);
		expect(Chart.getChart(canvas)).toBe(chart);
		expect(chart.data.datasets[0]).toBe(a);
		expect(chart.data.datasets[1]).toBe(b);
		expect(chart.data.datasets[0].data).toEqual([2]);
		expect(chart.data.labels).toEqual(["2"]);
		expect(chart.isDatasetVisible(0)).toBe(false);
		expect(update).toHaveBeenCalledOnce();
		for (const kind of ["line", "pie", "doughnut"] as const) {
			const previous = Chart.getChart(canvas);
			await render(kind, 3);
			expect(Chart.registry.getController(kind)).toBeDefined();
			expect(Chart.getChart(canvas)).toBeDefined();
			expect(Chart.getChart(canvas)).not.toBe(previous);
		}
		await act(async () => root.render(null));
		expect(Chart.getChart(canvas)).toBeUndefined();
	} finally {
		await act(async () => root.unmount());
		vi.restoreAllMocks();
	}
});
