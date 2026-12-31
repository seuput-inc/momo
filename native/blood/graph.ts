import { fitCamera } from "../../src/renderer/components/home-repo/graph-geometry";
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
}
