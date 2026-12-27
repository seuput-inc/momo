/**
 * The whole graph in a corner with a frame around what the big picture shows. A press or a drag moves the view there.
 * It is a pointer's shortcut: with the keyboard the arrows, + − and 0 reach every place, so it takes no tab stop.
 */
import { type PointerEvent, type Ref, useEffect, useImperativeHandle, useRef } from "react";
import type { GraphColors } from "./graph-canvas";
import { fitCamera, type GraphCamera, type GraphPoint } from "./graph-geometry";
import type { GraphModel } from "./graph-model";

const WIDTH = 148;
const HEIGHT = 96;
/** While the graph settles the small picture follows a few times a second. */
const EVERY_MS = 120;

export interface GraphMinimapHandle {
	paint: (
		model: GraphModel,
		positions: Float32Array,
		view: GraphCamera,
		size: { width: number; height: number },
		colors: GraphColors,
	) => void;
}

export function GraphMinimap({ ref, onMove }: { ref: Ref<GraphMinimapHandle>; onMove: (to: GraphPoint) => void }) {
	const canvas = useRef<HTMLCanvasElement>(null);
	const frame = useRef<HTMLDivElement>(null);
	const drawn = useRef<{ positions: Float32Array; colors: GraphColors; camera: GraphCamera; time: number } | null>(
		null,
	);
	const late = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
	useEffect(() => () => clearTimeout(late.current), []);

	useImperativeHandle(ref, () => ({
		paint: (model, positions, view, size, colors) => {
			const before = drawn.current;
			const time = performance.now();
			const dots = () => {
				const element = canvas.current;
				const context = element?.getContext("2d");
				if (!element || !context) return;
				const ratio = window.devicePixelRatio || 1;
				element.width = WIDTH * ratio;
				element.height = HEIGHT * ratio;
				const camera = fitCamera(positions, WIDTH, HEIGHT, { x: 14, y: 14 }, 0);
				context.setTransform(ratio, 0, 0, ratio, 0, 0);
				const dot = model.nodes.length > 400 ? 1.5 : 2.5;
				context.globalAlpha = 0.85;
				model.nodes.forEach((node, index) => {
					context.fillStyle = colors.types[node.type];
					context.fillRect(
						((positions[index * 2] ?? 0) - camera.x) * camera.scale + WIDTH / 2 - dot / 2,
						((positions[index * 2 + 1] ?? 0) - camera.y) * camera.scale + HEIGHT / 2 - dot / 2,
						dot,
						dot,
					);
				});
				drawn.current = { positions, colors, camera, time: performance.now() };
			};
			if (before?.positions !== positions || before.colors !== colors) {
				clearTimeout(late.current);
				if (!before || before.colors !== colors || time - before.time >= EVERY_MS) dots();
				else late.current = setTimeout(dots, EVERY_MS);
			}
			const camera = drawn.current?.camera;
			if (!camera || !frame.current) return;
			const [wide, high] = [(size.width / view.scale) * camera.scale, (size.height / view.scale) * camera.scale];
			const left = (view.x - camera.x) * camera.scale + WIDTH / 2 - wide / 2;
			const top = (view.y - camera.y) * camera.scale + HEIGHT / 2 - high / 2;
			const [x, y] = [Math.max(0, left), Math.max(0, top)];
			Object.assign(frame.current.style, {
				transform: `translate(${x}px, ${y}px)`,
				width: `${Math.max(6, Math.min(WIDTH, left + wide) - x)}px`,
				height: `${Math.max(6, Math.min(HEIGHT, top + high) - y)}px`,
				// With all of the graph in view there is nothing to frame.
				opacity: left <= 0 && top <= 0 && left + wide >= WIDTH && top + high >= HEIGHT ? "0" : "1",
			});
		},
	}));

	const move = (event: PointerEvent) => {
		const camera = drawn.current?.camera;
		if (!camera || event.buttons === 0) return;
		const bounds = event.currentTarget.getBoundingClientRect();
		onMove({
			x: (event.clientX - bounds.left - WIDTH / 2) / camera.scale + camera.x,
			y: (event.clientY - bounds.top - HEIGHT / 2) / camera.scale + camera.y,
		});
	};
	return (
		<div
			aria-hidden
			className="omp-graph-map"
			data-graph-minimap
			onPointerDown={event => {
				event.currentTarget.setPointerCapture(event.pointerId);
				move(event);
			}}
			onPointerMove={move}
			style={{ width: WIDTH, height: HEIGHT }}
		>
			<canvas className="block size-full" ref={canvas} />
			<div className="omp-graph-map-view" ref={frame} />
		</div>
	);
}
