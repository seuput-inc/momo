import assert from "node:assert/strict";
import {
	type Box,
	clampView,
	panView,
	panWithin,
	pinchView,
	tapView,
	zoomView,
} from "../../src/renderer/lib/pinch-view";
import type { Compare } from "./verify";

export function verifyPictures(compare: Compare) {
	const boxes: Box[] = [
		[400, 600],
		[960, 320],
		[375.5, 375.5],
		[0, 200],
	].flatMap(([width, height]) => [undefined, 0, 0.25, 0.75, 1, 2, 4].map(aspect => ({ width, height, aspect })));
	const bounds = boxes.flatMap(box =>
		[0.5, 1, 1.125, 2, 2.5, 4, 8, 9].flatMap(scale =>
			[
				[0, 0],
				[-75.25, -100],
				[36.5, -4000],
				[-4000, 300],
				[-8000, -8000],
			].map(([x, y]) => ({ box, view: { scale, x, y } })),
		),
	);
	compare("view_bounds", bounds, ({ box, view }) => clampView(view, box));

	const candidates = boxes.flatMap(box =>
		[1, 1.25, 2, 4, 8].flatMap(scale =>
			[0, 0.5, 1].map(edge => ({
				box,
				view: clampView({ scale, x: box.width * (1 - scale) * edge, y: box.height * (1 - scale) * edge }, box),
			})),
		),
	);
	// Clamping can collapse different edges to the same centered starting view.
	// JSON encodes -0 as 0. Give both implementations the same starting coordinates
	// even when a subpixel pinch returns the input unchanged.
	const starts = [...new Map(candidates.map(start => [JSON.stringify(start), start])).values()].map(
		({ box, view }) => ({
			box,
			view: { ...view, x: view.x + 0, y: view.y + 0 },
		}),
	);
	const pans = starts.flatMap(start =>
		[
			[0, 0],
			[20, -40],
			[-50.25, 4.5],
			[1500, 3000],
			[-5000, -4000],
		].map(([x, y]) => ({ ...start, delta: { x, y } })),
	);
	compare("view_pan", pans, ({ box, view, delta }) => {
		const result = panWithin(view, delta, box);
		assert.deepStrictEqual(result.view, panView(view, delta, box));
		return result;
	});

	const anchors = starts.flatMap(({ box, view }) =>
		[
			{ x: 0, y: 0 },
			{ x: box.width / 2, y: box.height / 2 },
			{ x: box.width, y: box.height },
		].map(at => ({ view, box, at })),
	);
	const zooms = anchors.flatMap(anchor => [0.25, 1, 1.125, 2.5, 10].map(factor => ({ ...anchor, factor })));
	compare("view_zoom", zooms, ({ view, box, at, factor }) => zoomView(view, factor, at, box));

	const taps = [
		...anchors,
		...boxes.flatMap(box =>
			[1, 1.00001].map(scale => ({ box, view: { scale, x: 0, y: 0 }, at: { x: 32.75, y: 40.125 } })),
		),
	];
	compare("view_tap", taps, ({ view, box, at }) => tapView(view, at, box));

	function fingers(x: number, y: number, dx: number, dy: number) {
		return { a: { x: x - dx / 2, y: y - dy / 2 }, b: { x: x + dx / 2, y: y + dy / 2 } };
	}
	const pinches = starts.flatMap(({ box, view }) => {
		const x = box.width / 2,
			y = box.height / 2;
		// Initial and final spreads, followed by the translation of their midpoint.
		return [
			[0, 0, 80, 0, 8, 0],
			[0, 0.875, 0, 90, 5, 10],
			[1, 0, 0, 20, -80, 50],
			[96, 0, 192, 0, 0, 0],
			[0, 128, 0, 32, 10, -70],
			[48, 64, 0, 0, 0, 0],
			[30, 40, -80, 60, 23.75, 10],
			[64, 64, -32, 32, -10, 40],
			[60, 80, 47, 31, -3, 7],
			[120, 0, 120, 0, 500, -450],
		].map(([dx, dy, ex, ey, tx, ty]) => ({
			box,
			view,
			before: fingers(x, y, dx, dy),
			after: fingers(x + tx, y + ty, ex, ey),
		}));
	});
	compare("view_pinch", pinches, ({ box, view, before, after }) =>
		pinchView(view, [before.a, before.b], [after.a, after.b], box),
	);
}
