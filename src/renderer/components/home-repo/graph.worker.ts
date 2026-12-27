/** The knowledge graph's layout off the page's thread. One message carries at most one frame's steps. */
import { createGraphLayout, type GraphLayout, type GraphLayoutInput } from "./graph-layout";

export type GraphWorkerRequest =
	| { type: "start"; input: GraphLayoutInput; settled: boolean }
	| { type: "hold"; index: number; at: { x: number; y: number } | null };
export interface GraphWorkerReply {
	positions: Float32Array;
	resting: boolean;
}

const FRAME_MS = 16;
let layout: GraphLayout | null = null;
let timer: ReturnType<typeof setTimeout> | undefined;

function step(): void {
	timer = undefined;
	if (!layout) return;
	const until = performance.now() + FRAME_MS / 2;
	let moving = layout.tick();
	while (moving && performance.now() < until) moving = layout.tick();
	self.postMessage({ positions: layout.positions.slice(), resting: !moving } satisfies GraphWorkerReply);
	if (moving) timer = setTimeout(step, FRAME_MS / 2);
}

self.onmessage = ({ data }: MessageEvent<GraphWorkerRequest>) => {
	if (data.type === "start") {
		layout = createGraphLayout(data.input);
		// With motion off, or a graph that only changed its filter, the first picture is the settled one.
		if (data.settled) for (let left = 400; left > 0 && layout.tick(); left--);
	} else layout?.hold(data.index, data.at);
	if (timer === undefined) step();
};
