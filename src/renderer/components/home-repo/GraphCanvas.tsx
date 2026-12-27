/**
 * The interactive picture of the graph: drag to move, wheel or pinch to zoom, hover to light a page's neighbours, drag
 * a node, press it to open it. A large graph starts as its projects, and opens into their pages as it is zoomed in or a
 * project is pressed. With the keyboard the arrows step to the nearest node that way, Enter opens it, + − 0
 * zoom, and each step is announced. The layout runs in a worker; where one cannot start it runs here in short steps.
 */
import { Maximize, Minus, Plus } from "lucide-react";
import { type KeyboardEvent, type PointerEvent, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { fill, useHomeWords } from "../../locales/home-repo";
import { IconButton } from "../common";
import type { GraphWorkerReply, GraphWorkerRequest } from "./graph.worker";
import {
	clusterCorners,
	clustered,
	clusterPlaces,
	drawGraph,
	fitCamera,
	type GraphCamera,
	type GraphColors,
	graphColors,
	nodeAt,
	OPEN_ZOOM,
	SCALE,
} from "./graph-canvas";
import { createGraphLayout, type GraphLayoutInput } from "./graph-layout";
import type { GraphClusters, GraphModel, GraphNode } from "./graph-model";

/** Runs the layout and reports each picture. Returns how to hold a node, and the stop. */
function runLayout(
	input: GraphLayoutInput,
	settled: boolean,
	onFrame: (reply: GraphWorkerReply) => void,
): { hold: (index: number, at: { x: number; y: number } | null) => void; stop: () => void } {
	let stopped = false;
	let frame = 0;
	let local: ReturnType<typeof createGraphLayout> | null = null;
	const step = () => {
		frame = 0;
		if (stopped || !local) return;
		const until = performance.now() + 8;
		let moving = local.tick();
		while (moving && performance.now() < until) moving = local.tick();
		onFrame({ positions: local.positions.slice(), resting: !moving });
		if (moving) frame = requestAnimationFrame(step);
	};
	const here = () => {
		if (stopped || local) return;
		local = createGraphLayout(input);
		if (settled) for (let left = 400; left > 0 && local.tick(); left--);
		step();
	};
	let worker: Worker | null = null;
	try {
		worker = new Worker(new URL("./graph.worker.ts", import.meta.url), { type: "module" });
		worker.onmessage = ({ data }: MessageEvent<GraphWorkerReply>) => !stopped && onFrame(data);
		worker.onerror = event => {
			event.preventDefault();
			worker?.terminate();
			worker = null;
			here();
		};
		worker.postMessage({ type: "start", input, settled } satisfies GraphWorkerRequest);
	} catch {
		worker = null;
		here();
	}
	return {
		hold: (index, at) => {
			if (worker) worker.postMessage({ type: "hold", index, at } satisfies GraphWorkerRequest);
			else if (local) {
				local.hold(index, at);
				if (!frame) frame = requestAnimationFrame(step);
			}
		},
		stop: () => {
			stopped = true;
			worker?.terminate();
			cancelAnimationFrame(frame);
		},
	};
}

const motionOff = (): boolean =>
	window.matchMedia?.("(prefers-reduced-motion: reduce)").matches === true ||
	document.documentElement.dataset.gpu === "software";

export function GraphCanvas({
	model,
	clusters,
	currentPath,
	onOpen,
}: {
	model: GraphModel;
	/** The model's projects, when it has several. */
	clusters: GraphClusters | null;
	currentPath: string | null;
	onOpen: (node: GraphNode) => void;
}) {
	const words = useHomeWords();
	const box = useRef<HTMLDivElement>(null);
	const canvas = useRef<HTMLCanvasElement>(null);
	const modelRef = useRef(model);
	modelRef.current = model;
	const clustersRef = useRef(clusters);
	clustersRef.current = clusters;
	const positions = useRef<Float32Array>(new Float32Array());
	const centres = useRef<Float32Array>(new Float32Array());
	/** Whether projects stand for their pages now. A focus index counts within what is shown. */
	const [grouped, setGrouped] = useState(false);
	const groupedRef = useRef(false);
	const fitted = useRef(1);
	const shownModel = () => (groupedRef.current && clustersRef.current ? clustersRef.current.model : modelRef.current);
	const shownPositions = () => (groupedRef.current ? centres.current : positions.current);
	const camera = useRef<GraphCamera>({ x: 0, y: 0, scale: 1 });
	/** The view follows the graph until the person moves it. */
	const following = useRef(true);
	const colors = useRef<GraphColors | null>(null);
	const layout = useRef<ReturnType<typeof runLayout> | null>(null);
	const pending = useRef(0);
	const [focus, setFocus] = useState(-1);
	const focusRef = useRef(focus);
	focusRef.current = focus;
	const [resting, setResting] = useState(false);
	const current = useMemo(
		() => (currentPath ? model.nodes.findIndex(node => node.path === currentPath) : -1),
		[model, currentPath],
	);
	const currentRef = useRef(current);
	currentRef.current = current;

	const draw = useCallback(() => {
		if (pending.current) return;
		pending.current = requestAnimationFrame(() => {
			pending.current = 0;
			const element = canvas.current;
			const context = element?.getContext("2d");
			if (!element || !context) return;
			const { clientWidth: width, clientHeight: height } = element;
			const ratio = window.devicePixelRatio || 1;
			if (element.width !== Math.round(width * ratio) || element.height !== Math.round(height * ratio)) {
				element.width = Math.round(width * ratio);
				element.height = Math.round(height * ratio);
			}
			if (positions.current.length !== modelRef.current.nodes.length * 2) return;
			const groups = clustersRef.current;
			const places = groups && clusterPlaces(groups, positions.current);
			const extent = places ? Float32Array.from(clusterCorners(places)) : positions.current;
			const whole = fitCamera(extent, width, height);
			fitted.current = whole.scale;
			if (following.current) camera.current = whole;
			if (places) centres.current = places.centres;
			const next = groups !== null && clustered(modelRef.current.nodes.length, camera.current.scale, whole.scale);
			if (next !== groupedRef.current) {
				groupedRef.current = next;
				focusRef.current = -1;
				setGrouped(next);
				setFocus(-1);
			}
			const at = currentRef.current;
			colors.current ??= graphColors(element);
			drawGraph(context, {
				model: next && groups ? groups.model : modelRef.current,
				positions: next ? centres.current : positions.current,
				camera: camera.current,
				colors: colors.current,
				width,
				height,
				ratio,
				focus: focusRef.current,
				current: next && groups && at >= 0 ? (groups.of[at] ?? -1) : at,
				around: groups && places && !next ? { clusters: groups, ...places } : null,
			});
		});
	}, []);

	const places = useRef(new Map<string, readonly [number, number]>());
	useEffect(() => {
		const { nodes, links } = model;
		const before = new Float32Array(nodes.length * 2);
		nodes.forEach((node, index) => {
			const place = places.current.get(node.id);
			before[index * 2] = place?.[0] ?? Number.NaN;
			before[index * 2 + 1] = place?.[1] ?? Number.NaN;
		});
		const flat = new Uint32Array(links.length * 2);
		links.forEach(({ source, target }, index) => {
			flat[index * 2] = source;
			flat[index * 2 + 1] = target;
		});
		following.current = true;
		setFocus(-1);
		setResting(false);
		const input = { count: nodes.length, links: flat, groups: clusters?.of, positions: before };
		const run = runLayout(input, motionOff(), reply => {
			positions.current = reply.positions;
			nodes.forEach((node, index) => {
				places.current.set(node.id, [reply.positions[index * 2] ?? 0, reply.positions[index * 2 + 1] ?? 0]);
			});
			setResting(reply.resting);
			draw();
		});
		layout.current = run;
		return () => {
			run.stop();
			layout.current = null;
		};
	}, [model, clusters, draw]);

	// biome-ignore lint/correctness/useExhaustiveDependencies: the drawing reads both from refs.
	useEffect(draw, [draw, focus, current]);
	useEffect(() => {
		const element = box.current;
		if (!element) return;
		const sized = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(draw);
		sized?.observe(element);
		// A theme change repaints with its own colours.
		const themed = new MutationObserver(() => {
			colors.current = null;
			draw();
		});
		themed.observe(document.documentElement, { attributes: true });
		// React listens to the wheel passively, and a zoom must not scroll the page.
		const onWheel = (event: WheelEvent) => {
			event.preventDefault();
			const bounds = element.getBoundingClientRect();
			zoomRef.current(Math.exp(-event.deltaY * (event.ctrlKey ? 0.01 : 0.0018)), {
				x: event.clientX - bounds.left,
				y: event.clientY - bounds.top,
			});
		};
		element.addEventListener("wheel", onWheel, { passive: false });
		return () => {
			sized?.disconnect();
			themed.disconnect();
			element.removeEventListener("wheel", onWheel);
			cancelAnimationFrame(pending.current);
			pending.current = 0;
		};
	}, [draw]);

	const size = () => ({ width: canvas.current?.clientWidth ?? 0, height: canvas.current?.clientHeight ?? 0 });
	const toGraph = (point: { x: number; y: number }) => {
		const { width, height } = size();
		const { x, y, scale } = camera.current;
		return { x: (point.x - width / 2) / scale + x, y: (point.y - height / 2) / scale + y };
	};
	const zoom = (factor: number, at?: { x: number; y: number }) => {
		const { width, height } = size();
		const point = at ?? { x: width / 2, y: height / 2 };
		const held = toGraph(point);
		const scale = Math.min(SCALE.max, Math.max(SCALE.min, camera.current.scale * factor));
		following.current = false;
		camera.current = {
			scale,
			x: held.x - (point.x - width / 2) / scale,
			y: held.y - (point.y - height / 2) / scale,
		};
		draw();
	};
	const zoomRef = useRef(zoom);
	zoomRef.current = zoom;
	/** Moves in on one project until its pages show. */
	const openCluster = (cluster: number) => {
		const { width, height } = size();
		const members = [...(clusters?.of ?? [])].flatMap((group, index) => (group === cluster ? [index] : []));
		const places = members.flatMap(index => [
			positions.current[index * 2] ?? 0,
			positions.current[index * 2 + 1] ?? 0,
		]);
		const near = fitCamera(Float32Array.from(places), width, height);
		following.current = false;
		camera.current = { ...near, scale: Math.max(near.scale, fitted.current * OPEN_ZOOM * 1.01) };
		draw();
	};
	const activate = (index: number) => {
		const node = shownModel().nodes[index];
		if (node?.kind === "cluster") openCluster(index);
		else if (node) onOpen(node);
	};
	const showAll = () => {
		following.current = true;
		draw();
	};

	const pointers = useRef(new Map<number, { x: number; y: number }>());
	const press = useRef<{ node: number; cluster: boolean; x: number; y: number; moved: boolean } | null>(null);
	const local = (event: PointerEvent) => {
		const bounds = event.currentTarget.getBoundingClientRect();
		return { x: event.clientX - bounds.left, y: event.clientY - bounds.top };
	};
	const hit = (event: PointerEvent, point: { x: number; y: number }) =>
		nodeAt(shownModel(), shownPositions(), camera.current, toGraph(point), event.pointerType === "mouse" ? 5 : 16);
	const letGo = (event: PointerEvent) => {
		pointers.current.delete(event.pointerId);
		const held = press.current;
		press.current = null;
		if (held && held.node >= 0 && !held.cluster && held.moved) layout.current?.hold(held.node, null);
		return held;
	};

	const inView = (index: number): boolean => {
		const { width, height } = size();
		const { x, y, scale } = camera.current;
		const places = shownPositions();
		return (
			Math.abs((places[index * 2] ?? 0) - x) * scale < width / 2 &&
			Math.abs((places[index * 2 + 1] ?? 0) - y) * scale < height / 2
		);
	};
	/** The nearest node in a direction, measured on screen within a quarter turn. */
	const towards = (dx: number, dy: number): number => {
		const nodes = shownModel().nodes;
		const places = shownPositions();
		const at = (index: number, axis: 0 | 1) => places[index * 2 + axis] ?? 0;
		if (focus < 0) {
			const open = groupedRef.current && current >= 0 ? (clusters?.of[current] ?? -1) : current;
			if (open >= 0 && inView(open)) return open;
			const { x, y } = camera.current;
			const away = (index: number) => Math.hypot(at(index, 0) - x, at(index, 1) - y);
			return nodes.reduce((best, _, index) => (away(index) < away(best) ? index : best), 0);
		}
		let best = focus;
		let nearest = Infinity;
		for (let index = 0; index < nodes.length; index++) {
			const x = at(index, 0) - at(focus, 0);
			const y = at(index, 1) - at(focus, 1);
			const along = x * dx + y * dy;
			const across = Math.abs(x * dy - y * dx);
			if (index === focus || along <= 0 || across > along) continue;
			const distance = along + across * 2;
			if (distance < nearest) {
				nearest = distance;
				best = index;
			}
		}
		return best;
	};
	const onKeyDown = (event: KeyboardEvent) => {
		const arrows: Record<string, [number, number]> = {
			ArrowLeft: [-1, 0],
			ArrowRight: [1, 0],
			ArrowUp: [0, -1],
			ArrowDown: [0, 1],
		};
		const arrow = arrows[event.key];
		if (arrow) {
			const next = towards(...arrow);
			setFocus(next);
			if (!inView(next)) {
				following.current = false;
				const places = shownPositions();
				camera.current = { ...camera.current, x: places[next * 2] ?? 0, y: places[next * 2 + 1] ?? 0 };
			}
		}
		// ime-ok: the canvas takes no text, so no composition is live.
		else if (event.key === "Enter" && focus >= 0) activate(focus);
		else if (event.key === "+" || event.key === "=") zoom(1.25);
		else if (event.key === "-") zoom(0.8);
		else if (event.key === "0") showAll();
		else return;
		event.preventDefault();
	};

	const focused = (grouped && clusters ? clusters.model : model).nodes[focus];
	const documents = model.nodes.filter(node => node.kind === "document").length;
	return (
		<div className="relative min-h-0 flex-1 overflow-hidden" data-graph-resting={resting || undefined} ref={box}>
			<canvas
				aria-label={fill(words.graphLabel, { nodes: documents, links: model.links.length })}
				className="absolute inset-0 size-full touch-none outline-none focus-visible:shadow-[inset_0_0_0_2px_var(--sc-focus-ring)]"
				data-graph-clusters={grouped ? clusters?.model.nodes.length : undefined}
				data-graph-links={model.links.length}
				data-graph-nodes={model.nodes.length}
				onKeyDown={onKeyDown}
				onPointerCancel={letGo}
				onPointerDown={event => {
					if (event.button !== 0) return;
					event.currentTarget.setPointerCapture(event.pointerId);
					const point = local(event);
					pointers.current.set(event.pointerId, point);
					press.current =
						pointers.current.size === 1
							? { node: hit(event, point), cluster: groupedRef.current, ...point, moved: false }
							: null;
				}}
				onPointerLeave={event => event.pointerType === "mouse" && pointers.current.size === 0 && setFocus(-1)}
				onPointerMove={event => {
					const point = local(event);
					const last = pointers.current.get(event.pointerId);
					if (!last) {
						if (event.pointerType === "mouse") setFocus(hit(event, point));
						return;
					}
					const other = [...pointers.current].find(([id]) => id !== event.pointerId)?.[1];
					pointers.current.set(event.pointerId, point);
					if (other) {
						const span = (a: { x: number; y: number }) => Math.hypot(a.x - other.x, a.y - other.y) || 1;
						zoom(span(point) / span(last), { x: (point.x + other.x) / 2, y: (point.y + other.y) / 2 });
						return;
					}
					const held = press.current;
					if (!held) return;
					if (!held.moved && Math.hypot(point.x - held.x, point.y - held.y) < 4) return;
					held.moved = true;
					following.current = false;
					if (held.node >= 0 && !held.cluster) layout.current?.hold(held.node, toGraph(point));
					else {
						camera.current.x -= (point.x - last.x) / camera.current.scale;
						camera.current.y -= (point.y - last.y) / camera.current.scale;
						draw();
					}
				}}
				onPointerUp={event => {
					const held = letGo(event);
					if (held && !held.moved && held.cluster === groupedRef.current) activate(held.node);
				}}
				ref={canvas}
				role="application"
				style={{ cursor: focus >= 0 ? "pointer" : "grab" }}
				tabIndex={0}
			/>
			<div className="absolute right-2 bottom-2 flex flex-col gap-1">
				<IconButton
					icon={<Plus />}
					label={words.zoomIn}
					onClick={() => zoom(1.25)}
					size="sm"
					tooltipSide="left"
					variant="secondary"
				/>
				<IconButton
					icon={<Minus />}
					label={words.zoomOut}
					onClick={() => zoom(0.8)}
					size="sm"
					tooltipSide="left"
					variant="secondary"
				/>
				<IconButton
					icon={<Maximize />}
					label={words.fit}
					onClick={showAll}
					size="sm"
					tooltipSide="left"
					variant="secondary"
				/>
			</div>
			<div aria-live="polite" className="sr-only">
				{focused &&
					(focused.kind === "cluster"
						? fill(words.graphCluster, { title: focused.title, n: focused.count ?? 0 })
						: fill(words.graphNode, { title: focused.title, n: focused.degree }))}
			</div>
		</div>
	);
}
