import { describe, expect, it } from "vitest";
import { FIT_VIEW, MAX_PINCH_SCALE, panView, panWithin, pinchView, tapView, zoomView } from "./pinch-view";

const box = { width: 400, height: 600 };

describe("pinchView: two fingers zoom a picture around the point between them", () => {
	it("doubles the scale when the fingers spread twice as far, keeping the point under them in place", () => {
		const view = pinchView(
			FIT_VIEW,
			[
				{ x: 150, y: 300 },
				{ x: 250, y: 300 },
			],
			[
				{ x: 100, y: 300 },
				{ x: 300, y: 300 },
			],
			box,
		);
		expect(view.scale).toBe(2);
		// The picture point at (200, 300) is still at (200, 300): 200 = x + 200 × 2.
		expect(view).toEqual({ scale: 2, x: -200, y: -300 });
	});

	it("never goes below the fit or past the maximum, and never shows an empty edge", () => {
		const out = pinchView(
			{ scale: 2, x: -200, y: -300 },
			[
				{ x: 100, y: 300 },
				{ x: 300, y: 300 },
			],
			[
				{ x: 190, y: 300 },
				{ x: 210, y: 300 },
			],
			box,
		);
		expect(out).toEqual(FIT_VIEW);
		const far = pinchView(
			FIT_VIEW,
			[
				{ x: 199, y: 300 },
				{ x: 201, y: 300 },
			],
			[
				{ x: 0, y: 300 },
				{ x: 400, y: 300 },
			],
			box,
		);
		expect(far.scale).toBe(MAX_PINCH_SCALE);
		// Fingers moved to the very left: the picture's left edge stops at the box's.
		const edge = pinchView(
			FIT_VIEW,
			[
				{ x: 150, y: 300 },
				{ x: 250, y: 300 },
			],
			[
				{ x: 300, y: 300 },
				{ x: 500, y: 300 },
			],
			box,
		);
		expect(edge.x).toBe(0);
	});
});

describe("panView and tapView", () => {
	it("moves a zoomed picture with one finger, never a fitted one, and stops at its edges", () => {
		expect(panView(FIT_VIEW, { x: 50, y: 50 }, box)).toEqual(FIT_VIEW);
		const zoomed = { scale: 2, x: -200, y: -300 };
		expect(panView(zoomed, { x: 80, y: -40 }, box)).toEqual({ scale: 2, x: -120, y: -340 });
		expect(panView(zoomed, { x: 500, y: 0 }, box).x).toBe(0);
		expect(panView(zoomed, { x: -500, y: 0 }, box).x).toBe(-400);
	});

	it("zooms in around the tapped point, and back to the fit on the next tap", () => {
		const view = tapView(FIT_VIEW, { x: 100, y: 200 }, box);
		expect(view).toEqual({ scale: 2.5, x: -150, y: -300 });
		expect(tapView(view, { x: 100, y: 200 }, box)).toEqual(FIT_VIEW);
	});
});

describe("panWithin: a zoomed file moves to its edge, then what is under the finger scrolls", () => {
	it("hands back the part of a move the edge stopped", () => {
		const zoomed = { scale: 2, x: -380, y: -300 };
		expect(panWithin(zoomed, { x: 0, y: -100 }, box)).toEqual({
			view: { scale: 2, x: -380, y: -400 },
			leftover: { x: 0, y: 0 },
		});
		// 20 px to the left edge of the picture: 20 move it, 30 are left to scroll.
		expect(panWithin(zoomed, { x: -50, y: 0 }, box)).toEqual({
			view: { scale: 2, x: -400, y: -300 },
			leftover: { x: -30, y: 0 },
		});
		// Not zoomed: the whole move is left to the page's own scrolling.
		expect(panWithin(FIT_VIEW, { x: 5, y: -40 }, box)).toEqual({ view: FIT_VIEW, leftover: { x: 5, y: -40 } });
	});
});

describe("object-contain image bounds", () => {
	it("locks the short axis of a 4:1 picture and pans only through visible pixels after further zoom", () => {
		const wide = { ...box, aspect: 4 };
		const tapped = tapView(FIT_VIEW, { x: 0, y: 0 }, wide);
		expect(tapped).toEqual({ scale: 2.5, x: 0, y: -450 });
		expect(panView(tapped, { x: -9999, y: 9999 }, wide)).toEqual({ ...tapped, x: -600 });
		const close = zoomView(tapped, 4, { x: 0, y: 0 }, wide);
		// At 8x only 200 pixels of the scaled 800px picture extend past the viewport.
		expect(close.y).toBe(-2000);
		expect(panView(close, { x: 0, y: -9999 }, wide).y).toBe(-2200);
	});
	it("centers a tall picture horizontally while pinching near an edge", () => {
		const tall = { width: 600, height: 400, aspect: 0.25 };
		const zoom = pinchView(
			FIT_VIEW,
			[
				{ x: 0, y: 0 },
				{ x: 0, y: 20 },
			],
			[
				{ x: 0, y: 0 },
				{ x: 0, y: 40 },
			],
			tall,
		);
		expect(zoom).toEqual({ scale: 2, x: -300, y: 0 });
	});
});
