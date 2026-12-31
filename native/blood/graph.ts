import {
	clusterAt,
	convexHull,
	fitCamera,
	hullPad,
	LABEL_SLOTS,
	LabelSpace,
	labelBox,
} from "../../src/renderer/components/home-repo/graph-geometry";
import type { Compare } from "./verify";

export function verifyGraph(compare: Compare) {
	const cameras = Array.from({ length: 256 }, (_, i) => {
		const positions = Float32Array.from({ length: i % 24 }, (_, j) =>
			i % 11 === 0 ? 0 : (((i * 37 + j * 59) % 137) - 68) * (i % 7 === 0 ? 1e6 : 1 / 3),
		);
		return {
			positions: Array.from(positions),
			width: [64, 520, 1280, 1920, 4000][i % 5],
			height: 80 + ((i * 43) % 1000),
			...(i % 3 === 0 ? { room: { x: 10.5, y: 25 } } : {}),
			...(i % 4 === 1 ? { least: 0.125 } : {}),
		};
	});
	compare("graph_camera", cameras, ({ positions, width, height, room, least }) =>
		fitCamera(Float32Array.from(positions), width, height, room, least),
	);

	const clouds = Array.from({ length: 288 }, (_, i) =>
		Array.from({ length: i % 19 }, (_, j) => {
			const k = i % 3 === 0 ? j % 5 : j;
			const x = (((k * 17 + i * 7) % 29) - 14) / 2;
			const y = i % 4 === 0 ? x * 2 + 1 : (((k * k + 7 * i) % 23) - 11) / 4;
			return { x: i % 7 === 0 ? 0 : x, y };
		}),
	);
	compare("graph_hull", clouds, points => convexHull(points));

	const selections = clouds.map((points, i) => ({
		hulls: [convexHull(points), convexHull(clouds[(i + 1) % clouds.length]), [{ x: 16, y: 16 }]],
		scale: [0.015, 0.25, 1, 1.2, 2, 5][i % 6],
		point: { x: ((i * 13) % 77) - 38, y: ((i * 11) % 51) - 25 },
	}));
	for (const scale of [0.015, 0.5, 1, 1.2, 3, 5]) {
		for (const offset of [-0.001, 0, 0.001]) {
			selections.push({ hulls: [[], [{ x: 0, y: 0 }]], scale, point: { x: hullPad(scale) / scale + offset, y: 0 } });
		}
	}
	compare("graph_cluster", selections, ({ hulls, scale, point }) => clusterAt(hulls, { x: 0, y: 0, scale }, point));

	const labels = Array.from({ length: 96 }, (_, i) => ({
		x: ((i * 23) % 257) - 128.25,
		y: ((i * 83) % 301) - 150,
		radius: [0, 3.4, 5, 12.75, 18][i % 5],
		width: [0, 7.25, 64, 136, 380.5][Math.floor(i / 5) % 5],
		height: 10 + (i % 7) * 1.5,
	})).flatMap(label => Array.from({ length: LABEL_SLOTS }, (_, slot) => ({ ...label, slot })));
	compare("graph_label", labels, ({ slot, x, y, radius, width, height }) =>
		labelBox(slot, x, y, radius, width, height),
	);

	const spaces = labels.map(({ slot, x, y, radius, width, height }, i) => {
		const page = { left: x - radius, top: y - radius, right: x + radius, bottom: y + radius };
		const box = labelBox(slot, x, y, radius, width, height);
		const edge = { ...page, left: page.right, right: page.right + 10 };
		const nearby = Array.from({ length: i % 9 }, (_, j) =>
			labelBox(j % 4, x + j * 11, y - j * 3, 3.5, 60 + j * 7, 12),
		);
		const taken = [page, ...nearby];
		if (i % 7 === 0) taken.push({ ...page });
		return {
			taken,
			queries: [
				{ box, own: 0 },
				{ box: page, own: null },
				{ box: page, own: 0 },
				{ box: edge, own: null },
				{ box: { ...edge, left: edge.left - 0.25 }, own: null },
				...nearby.map((item, j) => ({ box: item, own: j + 1 })),
			],
		};
	});
	compare("graph_space", spaces, ({ taken, queries }) => {
		const space = new LabelSpace();
		for (const box of taken) space.take(box);
		return queries.map(({ box, own }) => space.free(box, own === null ? undefined : taken[own]));
	});
}
