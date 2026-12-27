/**
 * The interactive picture of the graph: drag to move, wheel or pinch to zoom, hover to light a page's neighbours, drag
 * a node, press it to pick it, press it twice to open it. A large graph is met by its projects from afar, and by its
 * pages as it is zoomed in or a project is pressed. With the keyboard the arrows step to the nearest node that way,
 * Space picks it, Enter opens it, Escape lets it go, + − 0 zoom, and each step is announced. The layout runs in a
 * worker; where one cannot start it runs here in short steps. Every fade and camera move is a step of the one frame
 * loop in `paint`, which rests when nothing moves.
 */
import { Maximize, Minus, Plus } from "lucide-react";
import {
	type KeyboardEvent,
	type PointerEvent,
	type Ref,
	useCallback,
	useEffect,
	useImperativeHandle,
	useMemo,
	useRef,
	useState,
} from "react";
import { motionAllowed } from "../../lib/motion";
import { fill, useHomeWords } from "../../locales/home-repo";
import { IconButton } from "../common";
import { GraphMinimap, type GraphMinimapHandle } from "./GraphMinimap";
import type { GraphWorkerReply, GraphWorkerRequest } from "./graph.worker";
import { drawGraph, type GraphColors, graphColors, type LabelFades, shadesOf } from "./graph-canvas";
import {
	between,
	clusterAt,
	clusterCentres,
	clustered,
	clusterHulls,
	cubicOut,
	fitCamera,
	type GraphCamera,
	type GraphPoint,
	hullPad,
	nodeAt,
	OPEN_ZOOM,
	SCALE,
} from "./graph-geometry";
import { createGraphLayout, type GraphForces, type GraphLayoutInput } from "./graph-layout";
import { type GraphClusters, type GraphModel, type GraphNode, hopsFrom } from "./graph-model";
import { type GraphSettings, showsMinimap } from "./graph-settings";

interface RunningLayout {
	hold: (index: number, at: GraphPoint | null) => void;
	tune: (forces: GraphForces) => void;
	stop: () => void;
}

/** Runs the layout and reports each picture. */
function runLayout(
	input: GraphLayoutInput,
	settled: boolean,
	onFrame: (reply: GraphWorkerReply) => void,
): RunningLayout {
	let stopped = false;
	let frame = 0;
	let local: ReturnType<typeof createGraphLayout> | null = null;
	const step = () => {
		frame = 0;
		if (stopped || !local) return;
		const until = performance.now() + 8;
		let moving = local.tick();
		for (let left = local.stride - 1; left > 0 && moving && performance.now() < until; left--) moving = local.tick();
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
	const tell = (request: GraphWorkerRequest, change: (layout: ReturnType<typeof createGraphLayout>) => void) => {
		if (worker) worker.postMessage(request);
		else if (local) {
			change(local);
			if (!frame) frame = requestAnimationFrame(step);
		}
	};
	return {
		hold: (index, at) => tell({ type: "hold", index, at }, layout => layout.hold(index, at)),
		tune: forces => tell({ type: "tune", forces }, layout => layout.tune(forces)),
		stop: () => {
			stopped = true;
			worker?.terminate();
			cancelAnimationFrame(frame);
		},
	};
}

/** Two presses within this time and distance are one double press. */
const DOUBLE_MS = 350;
const DOUBLE_PX = 8;
/** How long the camera takes to a place the person asked for, and to follow one notch of a mouse wheel. */
const GLIDE_MS = 460;
const NOTCH_MS = 160;
/** The time a fade takes to go two thirds of its way. */
const FADE_MS = 70;
/** The zoom at which a found page is shown, at least. */
const NEAR = 1.15;
/** What the inspector takes with the gaps around it (home-repo.css): at the right, on a phone the lower part. */
const INSPECTOR = { wide: 288, high: 0.5 } as const;
/** Hops a focus lights. */
const SPOTLIGHT = 2;

export interface GraphCanvasHandle {
	/** Moves the view to a node. */
	show: (index: number) => void;
}

export function GraphCanvas({
	ref,
	model,
	clusters: projects,
	currentPath,
	selected,
	picked,
	marked,
	settings,
	covered,
	phone,
	typeName,
	onSelect,
	onOpen,
}: {
	ref: Ref<GraphCanvasHandle>;
	model: GraphModel;
	/** The model's projects, when it has several. */
	clusters: GraphClusters | null;
	currentPath: string | null;
	/** The picked node, -1 for none. */
	selected: number;
	/** The nodes a search or a type leaves lit; null for all. */
	picked: ReadonlySet<number> | null;
	/** The nodes a highlight marks. */
	marked: ReadonlySet<number> | null;
	settings: GraphSettings;
	/** Whether the inspector covers a part of the picture: what matters is shown beside it. */
	covered: boolean;
	phone: boolean;
	typeName: (node: GraphNode) => string;
	onSelect: (index: number) => void;
	onOpen: (node: GraphNode) => void;
}) {
	const words = useHomeWords();
	const { layout: mode, repulsion, distance } = settings;
	// Rings around one page say nothing of projects.
	const clusters = mode === "radial" ? null : projects;
	const box = useRef<HTMLDivElement>(null);
	const canvas = useRef<HTMLCanvasElement>(null);
	const minimap = useRef<GraphMinimapHandle>(null);
	const current = useMemo(
		() => (currentPath ? model.nodes.findIndex(node => node.path === currentPath) : -1),
		[model, currentPath],
	);
	const order = useMemo(
		() =>
			Uint32Array.from(model.nodes.keys()).sort(
				(a, b) => (model.nodes[b]?.degree ?? 0) - (model.nodes[a]?.degree ?? 0) || a - b,
			),
		[model],
	);
	/** What a radial layout is drawn around: the picked page, the open one, else the busiest. */
	const centre = mode === "radial" ? (selected >= 0 ? selected : current >= 0 ? current : (order[0] ?? 0)) : -1;
	const hops = useMemo(() => (centre >= 0 ? hopsFrom(model.near, centre) : null), [model, centre]);

	/** Whether the graph is met by its projects now. A focus index counts within what is met. */
	const [grouped, setGrouped] = useState(false);
	const groupedRef = useRef(false);
	const [focus, setFocus] = useState(-1);
	const [resting, setResting] = useState(false);
	const props = { model, clusters, current, selected, picked, marked, settings, order, centre, hops, focus, typeName };
	/** What the frame loop and the listeners read: the props of the last render. */
	const now = useRef(props);
	now.current = props;

	const positions = useRef<Float32Array>(new Float32Array());
	/** What follows from the positions, worked out once for each picture of the layout. */
	const measured = useRef<{
		of: Float32Array;
		clusters: GraphClusters | null;
		hops: Int32Array | null;
		extent: Float32Array;
		around: { clusters: GraphClusters; hulls: GraphPoint[][]; centres: Float32Array } | null;
		rings: number[];
	} | null>(null);
	const camera = useRef<GraphCamera>({ x: 0, y: 0, scale: 1 });
	const fitted = useRef(1);
	/** The view follows the graph until the person moves it. */
	const following = useRef(true);
	const glide = useRef<{ from: GraphCamera; to: () => GraphCamera; start: number; ms: number } | null>(null);
	const colors = useRef<GraphColors | null>(null);
	const layout = useRef<RunningLayout | null>(null);
	const pending = useRef(0);
	const last = useRef(0);
	const far = useRef(-1);
	const shades = useRef<Float32Array>(new Float32Array());
	const goals = useRef<{ key: readonly unknown[]; shades: Float32Array } | null>(null);
	const fades = useRef<LabelFades>(new Map());

	const measure = () => {
		const { model, clusters, hops, centre } = now.current;
		const of = positions.current;
		const known = measured.current;
		if (known?.of === of && known.clusters === clusters && known.hops === hops) return known;
		const hulls = clusters && clusterHulls(clusters, of);
		const around = clusters && hulls ? { clusters, hulls, centres: clusterCentres(clusters, of) } : null;
		// A radial view opens on its centre and the two rings around it, not on all that is further away.
		const inner = hops?.includes(1) ? hops : null;
		const extent = inner ? of.filter((_, at) => (inner[at >> 1] ?? -1) >= 0 && (inner[at >> 1] ?? 0) <= 2) : of;
		const rings: number[] = [];
		if (hops)
			for (let index = 0; index < model.nodes.length; index++) {
				const hop = hops[index] ?? -1;
				if (hop < 1) continue;
				const away = Math.hypot(
					(of[index * 2] ?? 0) - (of[centre * 2] ?? 0),
					(of[index * 2 + 1] ?? 0) - (of[centre * 2 + 1] ?? 0),
				);
				rings[hop - 1] = Math.max(rings[hop - 1] ?? 0, away);
			}
		measured.current = { of, clusters, hops, extent, around, rings };
		return measured.current;
	};
	const size = useCallback(
		() => ({ width: canvas.current?.clientWidth ?? 0, height: canvas.current?.clientHeight ?? 0 }),
		[],
	);

	/** The part of the picture under the inspector, once it is there. */
	const hidden = (share = covered ? 1 : 0) => ({
		x: phone ? 0 : INSPECTOR.wide * share,
		y: phone ? size().height * INSPECTOR.high * share : 0,
	});
	/** The camera that shows the whole graph; the rings also keep clear of the inspector. */
	const wholeView = (share: number): GraphCamera => {
		const { width, height } = size();
		// The projects' outlines and names, and what floats at the lower edge, need room of their own.
		const pad = hullPad(0.6) * 2;
		const room = phone ? { x: 64, y: 150 } : { x: 90 + pad, y: 100 + pad };
		const under = now.current.centre >= 0 ? hidden(share) : { x: 0, y: 0 };
		const camera = fitCamera(measure().extent, width - under.x, height - under.y, room);
		const lift = under.y > 0 ? 0 : phone ? 22 : 12;
		return {
			...camera,
			x: camera.x + under.x / 2 / camera.scale,
			y: camera.y + (under.y / 2 + lift) / camera.scale,
		};
	};
	const clear = useRef(0);

	/** Draws one picture and says whether the next one differs. */
	const paint = (time: number): boolean => {
		const element = canvas.current;
		const context = element?.getContext("2d");
		if (!element || !context) return false;
		const { model, clusters, current, selected, picked, marked, settings, order, centre, focus, typeName } =
			now.current;
		const { width, height } = size();
		const ratio = window.devicePixelRatio || 1;
		if (element.width !== Math.round(width * ratio) || element.height !== Math.round(height * ratio)) {
			element.width = Math.round(width * ratio);
			element.height = Math.round(height * ratio);
		}
		const count = model.nodes.length;
		if (positions.current.length !== count * 2 || width === 0) return false;
		const still = !motionAllowed();
		const pace = still ? 1 : 1 - Math.exp(-Math.min(64, time - last.current || 16) / FADE_MS);
		last.current = time;
		let moving = false;

		const { around, rings } = measure();
		const aside = covered ? 1 : 0;
		clear.current += (aside - clear.current) * pace;
		if (Math.abs(aside - clear.current) < 0.01) clear.current = aside;
		else moving = true;
		const whole = wholeView(clear.current);
		fitted.current = whole.scale;
		const move = glide.current;
		if (move) {
			const share = still ? 1 : (time - move.start) / move.ms;
			camera.current = between(move.from, move.to(), cubicOut(share));
			if (share >= 1) glide.current = null;
			else moving = true;
		} else if (following.current) camera.current = whole;

		const next = clusters !== null && clustered(count, camera.current.scale, whole.scale);
		if (next !== groupedRef.current) {
			groupedRef.current = next;
			now.current.focus = -1;
			setGrouped(next);
			setFocus(-1);
		}
		const met = now.current.focus === focus ? focus : -1;
		const goal = next ? 1 : 0;
		if (far.current < 0) far.current = goal;
		far.current += (goal - far.current) * pace;
		if (Math.abs(goal - far.current) < 0.02) far.current = goal;
		else moving = true;

		const node = next ? -1 : met;
		const spot = node >= 0 ? node : selected;
		const key = [model, spot, picked, marked];
		if (!goals.current || goals.current.key.some((value, at) => value !== key[at])) {
			const lit = picked ?? (marked && spot < 0 ? marked : null);
			goals.current = {
				key,
				shades: shadesOf(count, spot >= 0 ? hopsFrom(model.near, spot, SPOTLIGHT) : null, lit),
			};
		}
		const wanted = goals.current.shades;
		if (shades.current.length !== count) shades.current = wanted.slice();
		const shown = shades.current;
		for (let index = 0; index < count; index++) {
			const away = (wanted[index] ?? 1) - (shown[index] ?? 1);
			if (away === 0) continue;
			if (Math.abs(away) < 0.02) shown[index] = wanted[index] ?? 1;
			else {
				shown[index] = (shown[index] ?? 1) + away * pace;
				moving = true;
			}
		}

		colors.current ??= graphColors(element);
		const fading = drawGraph(context, {
			model,
			order,
			positions: positions.current,
			camera: camera.current,
			colors: colors.current,
			width,
			height,
			ratio,
			shades: shown,
			around,
			far: far.current,
			project: next ? met : -1,
			focus: node,
			selected,
			current,
			rings: centre >= 0 ? { centre, radii: rings } : null,
			marked,
			arrows: settings.arrows,
			density: settings.labels,
			fades: fades.current,
			pace,
			typeName: index => {
				const own = model.nodes[index];
				return own ? typeName(own) : "";
			},
		});
		minimap.current?.paint(model, positions.current, camera.current, { width, height }, colors.current);
		return moving || fading;
	};
	const paintRef = useRef(paint);
	paintRef.current = paint;
	const draw = useCallback(() => {
		const frame = (time: number) => {
			pending.current = 0;
			if (paintRef.current(time)) pending.current ||= requestAnimationFrame(frame);
			else last.current = 0;
		};
		pending.current ||= requestAnimationFrame(frame);
	}, []);

	const moveTo = (to: () => GraphCamera, ms = GLIDE_MS) => {
		glide.current = { from: { ...camera.current }, to, start: performance.now(), ms };
		draw();
	};
	const place = (index: number): GraphPoint => ({
		x: positions.current[index * 2] ?? 0,
		y: positions.current[index * 2 + 1] ?? 0,
	});
	useImperativeHandle(ref, () => ({
		show: index => {
			following.current = false;
			const scale = Math.min(2.2, Math.max(camera.current.scale, NEAR, fitted.current * OPEN_ZOOM * 1.05));
			const under = hidden(1);
			moveTo(() => {
				const { x, y } = place(index);
				return { x: x + under.x / 2 / scale, y: y + under.y / 2 / scale, scale };
			});
		},
	}));
	// A page picked where the inspector comes to stand moves out from under it.
	// biome-ignore lint/correctness/useExhaustiveDependencies: only a new pick moves the view.
	useEffect(() => {
		if (selected < 0 || mode === "radial" || glide.current) return;
		const { width, height } = size();
		const { x, y, scale } = camera.current;
		const under = hidden(1);
		const at = place(selected);
		const over = {
			x: (at.x - x) * scale + width / 2 - (width - under.x - 90),
			y: (at.y - y) * scale + height / 2 - (height - under.y - 60),
		};
		if (over.x <= 0 && (under.y === 0 || over.y <= 0)) return;
		following.current = false;
		const to = { x: x + Math.max(0, over.x) / scale, y: y + (under.y ? Math.max(0, over.y) / scale : 0), scale };
		moveTo(() => to);
	}, [selected]);

	const places = useRef(new Map<string, readonly [number, number]>());
	const forces = useRef({ repulsion, distance });
	forces.current = { repulsion, distance };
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
		glide.current = null;
		fades.current.clear();
		setFocus(-1);
		setResting(false);
		const { width, height } = size();
		const input: GraphLayoutInput = {
			count: nodes.length,
			links: flat,
			groups: clusters?.of,
			positions: before,
			mode,
			centre: Math.max(0, centre),
			aspect: height > 0 ? width / height : 1,
			forces: forces.current,
		};
		const run = runLayout(input, !motionAllowed(), reply => {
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
	}, [model, clusters, mode, centre, draw, size]);

	const tuned = useRef(forces.current);
	useEffect(() => {
		if (tuned.current.repulsion === repulsion && tuned.current.distance === distance) return;
		tuned.current = { repulsion, distance };
		setResting(false);
		layout.current?.tune(tuned.current);
	}, [repulsion, distance]);

	// Every render may change what is drawn: the frame reads it from `now`.
	useEffect(draw);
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
			// A mouse wheel comes in notches, which are smoothed; a trackpad is followed as it moves.
			const notch = !event.ctrlKey && Math.abs(event.deltaY) >= 100;
			zoomRef.current(
				Math.exp(-event.deltaY * (event.ctrlKey ? 0.01 : 0.0018)),
				{ x: event.clientX - bounds.left, y: event.clientY - bounds.top },
				notch ? NOTCH_MS : 0,
			);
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

	const toGraph = (point: GraphPoint, { x, y, scale } = camera.current): GraphPoint => {
		const { width, height } = size();
		return { x: (point.x - width / 2) / scale + x, y: (point.y - height / 2) / scale + y };
	};
	const zoom = (factor: number, at?: GraphPoint, ms = 0) => {
		const { width, height } = size();
		const point = at ?? { x: width / 2, y: height / 2 };
		// Zooms that follow each other add up, wherever the camera is on its way.
		const from = (ms > 0 && glide.current?.to()) || camera.current;
		const held = toGraph(point, from);
		const scale = Math.min(SCALE.max, Math.max(SCALE.min, from.scale * factor));
		const next = { scale, x: held.x - (point.x - width / 2) / scale, y: held.y - (point.y - height / 2) / scale };
		following.current = false;
		if (ms > 0) moveTo(() => next, ms);
		else {
			glide.current = null;
			camera.current = next;
			draw();
		}
	};
	const zoomRef = useRef(zoom);
	zoomRef.current = zoom;
	/** Moves in on one project until its pages show. */
	const openCluster = (cluster: number) => {
		const { width, height } = size();
		following.current = false;
		moveTo(() => {
			const members = positions.current.filter((_, at) => clusters?.of[at >> 1] === cluster);
			const near = fitCamera(members, width, height);
			return { ...near, scale: Math.max(near.scale, fitted.current * OPEN_ZOOM * 1.01) };
		});
	};
	const activate = (index: number) => {
		if (groupedRef.current) {
			if (index >= 0) openCluster(index);
			return;
		}
		const node = model.nodes[index];
		if (node) onOpen(node);
	};
	const showAll = () => {
		moveTo(() => wholeView(covered ? 1 : 0));
		following.current = true;
	};

	const pointers = useRef(new Map<number, GraphPoint>());
	const press = useRef<{ node: number; cluster: boolean; x: number; y: number; moved: boolean } | null>(null);
	const pressed = useRef<{ node: number; cluster: boolean; x: number; y: number; time: number } | null>(null);
	const local = (event: PointerEvent) => {
		const bounds = event.currentTarget.getBoundingClientRect();
		return { x: event.clientX - bounds.left, y: event.clientY - bounds.top };
	};
	const hit = (event: PointerEvent, point: GraphPoint) => {
		const at = toGraph(point);
		if (groupedRef.current) return clusterAt(measure().around?.hulls ?? [], camera.current, at);
		return nodeAt(
			model,
			positions.current,
			camera.current,
			at,
			event.pointerType === "mouse" ? 5 : 16,
			index => !picked || picked.has(index),
		);
	};
	/** Ends the press, and with it the hold on a dragged node: a held node keeps the layout running. */
	const endPress = () => {
		const held = press.current;
		press.current = null;
		if (held && held.node >= 0 && !held.cluster && held.moved) layout.current?.hold(held.node, null);
		return held;
	};
	const letGo = (event: PointerEvent) => {
		pointers.current.delete(event.pointerId);
		return endPress();
	};
	const onPress = (event: PointerEvent) => {
		const held = letGo(event);
		if (!held || held.moved || held.cluster !== groupedRef.current) return;
		const before = pressed.current;
		pressed.current = { ...held, time: event.timeStamp };
		if (
			before &&
			event.timeStamp - before.time < DOUBLE_MS &&
			Math.hypot(before.x - held.x, before.y - held.y) < DOUBLE_PX
		) {
			// The first press may have moved the graph: the second one means the same node.
			pressed.current = null;
			const node = before.cluster ? undefined : model.nodes[before.node];
			if (node) return onOpen(node);
			if (before.cluster && before.node >= 0) return;
			const under = clusterAt(measure().around?.hulls ?? [], camera.current, toGraph(held));
			if (under >= 0) openCluster(under);
			else zoom(OPEN_ZOOM, held, GLIDE_MS);
			return;
		}
		if (held.cluster) activate(held.node);
		else onSelect(held.node);
	};

	/** The middle of a project or a page, whichever is met now. */
	const metAt = (index: number): GraphPoint => {
		const { around } = measure();
		return groupedRef.current && around
			? { x: around.centres[index * 2] ?? 0, y: around.centres[index * 2 + 1] ?? 0 }
			: place(index);
	};
	const inView = (index: number): boolean => {
		const { width, height } = size();
		const { x, y, scale } = camera.current;
		const at = metAt(index);
		return Math.abs(at.x - x) * scale < width / 2 && Math.abs(at.y - y) * scale < height / 2;
	};
	/** The nearest node in a direction, measured on screen within a quarter turn. */
	const towards = (dx: number, dy: number): number => {
		const count = (grouped && clusters ? clusters.model : model).nodes.length;
		const start = focus >= 0 ? focus : grouped ? -1 : selected;
		if (start < 0) {
			const open = grouped && current >= 0 ? (clusters?.of[current] ?? -1) : current;
			if (open >= 0 && inView(open)) return open;
			const { x, y } = camera.current;
			const away = (index: number) => Math.hypot(metAt(index).x - x, metAt(index).y - y);
			let best = 0;
			for (let index = 1; index < count; index++) if (away(index) < away(best)) best = index;
			return best;
		}
		const from = metAt(start);
		let best = start;
		let nearest = Infinity;
		for (let index = 0; index < count; index++) {
			if (index === start || (!grouped && picked && !picked.has(index))) continue;
			const at = metAt(index);
			const [x, y] = [at.x - from.x, at.y - from.y];
			const along = x * dx + y * dy;
			const across = Math.abs(x * dy - y * dx);
			if (along <= 0 || across > along) continue;
			const distance = along + across * 2;
			if (distance < nearest) {
				nearest = distance;
				best = index;
			}
		}
		return best;
	};
	const onKeyDown = (event: KeyboardEvent) => {
		// With a modifier the key is the app's or the browser's.
		if (event.metaKey || event.ctrlKey || event.altKey) return;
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
				const { scale } = camera.current;
				moveTo(() => ({ ...metAt(next), scale }), NOTCH_MS);
			}
		}
		// ime-ok: the canvas takes no text, so no composition is live.
		else if (event.key === "Enter" && focus >= 0) activate(focus);
		else if (event.key === "Enter" && model.nodes[selected]) onOpen(model.nodes[selected]);
		else if (event.key === " " && focus >= 0) grouped ? activate(focus) : onSelect(focus);
		else if (event.key === "Escape" && selected >= 0) onSelect(-1);
		else if (event.key === "+" || event.key === "=") zoom(1.25, undefined, NOTCH_MS);
		else if (event.key === "-") zoom(0.8, undefined, NOTCH_MS);
		else if (event.key === "0") showAll();
		else return;
		event.preventDefault();
	};

	const focused = (grouped && clusters ? clusters.model : model).nodes[focus];
	const documents = model.nodes.filter(node => node.kind === "document").length;
	const mapped = showsMinimap(settings, model.nodes.length, phone);
	return (
		<div
			className="absolute inset-0 overflow-hidden"
			data-graph-layout={mode}
			data-graph-resting={resting || undefined}
			ref={box}
		>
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
					// A second finger makes a pinch of it.
					endPress();
					if (pointers.current.size === 1)
						press.current = { node: hit(event, point), cluster: groupedRef.current, ...point, moved: false };
				}}
				onPointerLeave={event => event.pointerType === "mouse" && pointers.current.size === 0 && setFocus(-1)}
				onPointerMove={event => {
					const point = local(event);
					const before = pointers.current.get(event.pointerId);
					if (!before) {
						if (event.pointerType === "mouse") setFocus(hit(event, point));
						return;
					}
					const other = [...pointers.current].find(([id]) => id !== event.pointerId)?.[1];
					pointers.current.set(event.pointerId, point);
					if (other) {
						const span = (a: GraphPoint) => Math.hypot(a.x - other.x, a.y - other.y) || 1;
						zoom(span(point) / span(before), { x: (point.x + other.x) / 2, y: (point.y + other.y) / 2 });
						return;
					}
					const held = press.current;
					if (!held) return;
					if (!held.moved && Math.hypot(point.x - held.x, point.y - held.y) < 4) return;
					held.moved = true;
					following.current = false;
					glide.current = null;
					if (held.node >= 0 && !held.cluster) {
						setResting(false);
						layout.current?.hold(held.node, toGraph(point));
					} else {
						camera.current.x -= (point.x - before.x) / camera.current.scale;
						camera.current.y -= (point.y - before.y) / camera.current.scale;
						draw();
					}
				}}
				onPointerUp={onPress}
				ref={canvas}
				role="application"
				style={{ cursor: focus >= 0 ? "pointer" : "grab" }}
				tabIndex={0}
			/>
			<div className="omp-graph-corner">
				{mapped && (
					<GraphMinimap
						onMove={({ x, y }) => {
							following.current = false;
							glide.current = null;
							camera.current = { ...camera.current, x, y };
							draw();
						}}
						ref={minimap}
					/>
				)}
				<div className="omp-graph-zoom">
					<IconButton
						icon={<Plus />}
						label={words.zoomIn}
						onClick={() => zoom(1.4, undefined, NOTCH_MS * 1.5)}
						size="sm"
						tooltipSide="left"
					/>
					<IconButton
						icon={<Minus />}
						label={words.zoomOut}
						onClick={() => zoom(1 / 1.4, undefined, NOTCH_MS * 1.5)}
						size="sm"
						tooltipSide="left"
					/>
					<IconButton icon={<Maximize />} label={words.fit} onClick={showAll} size="sm" tooltipSide="left" />
				</div>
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
