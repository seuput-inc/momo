import assert from "node:assert/strict";
import { type Box, clampView, panView, panWithin } from "../../src/renderer/lib/pinch-view";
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
	const starts = [...new Map(candidates.map(start => [JSON.stringify(start), start])).values()];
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
}
