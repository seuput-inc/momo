import { describe, expect, it } from "vitest";
import { PREVIEW_VIEWPORTS, type PreviewBounds } from "../../shared/preview";
import { previewLayout } from "./layout";

describe("preview native bounds", () => {
	const layout = (bounds: PreviewBounds, visible: boolean, window: number[]) =>
		previewLayout({ bounds, visible, window, frame: null, zoom: 1, docked: false }).page;

	it("clamps the native view to its owner window", () => {
		expect(layout({ x: 800.2, y: 100.7, width: 500, height: 900 }, true, [1000, 700])).toEqual({
			bounds: { x: 800, y: 101, width: 200, height: 599 },
			visible: true,
		});
	});
	it("hides hidden, covered, zero-sized and invalid surfaces", () => {
		const small = { x: 0, y: 0, width: 10, height: 10 };
		expect(layout(small, false, [100, 100])).toEqual({ bounds: small, visible: false });
		expect(layout({ ...small, x: 1000 }, true, [100, 100])).toEqual({
			bounds: { ...small, x: 100, width: 0 },
			visible: false,
		});
		expect(layout({ ...small, x: NaN }, true, [100, 100])).toEqual({ bounds: null, visible: false });
	});
	it("fits a responsive frame centred and scaled down, never up", () => {
		const panel = { x: 100, y: 50, width: 600, height: 1000 };
		const fitFrame = (bounds: PreviewBounds, frame: keyof typeof PREVIEW_VIEWPORTS) =>
			previewLayout({
				bounds,
				frame: PREVIEW_VIEWPORTS[frame],
				zoom: 1,
				visible: true,
				window: null,
				docked: false,
			});
		expect(fitFrame(panel, "fill")).toMatchObject({ page: { bounds: panel }, factor: 1 });
		expect(fitFrame(panel, "phone")).toMatchObject({
			page: { bounds: { x: 205, y: 50, width: 390, height: 844 } },
			factor: 1,
		});
		expect(fitFrame(panel, "tablet")).toMatchObject({
			page: { bounds: { width: 600, height: 800 } },
			factor: 600 / 768,
		});
		expect(fitFrame({ x: 0, y: 0, width: 100, height: 100 }, "laptop").factor).toBe(0.25);
		expect(fitFrame({ x: 0, y: 0, width: 0, height: 0 }, "phone").factor).toBe(1);
	});
});
