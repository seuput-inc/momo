import { type Box, clampView } from "../../src/renderer/lib/pinch-view";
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
}
