/** Draws the knowledge graph. No React and no state but the names' fades: GraphCanvas.tsx owns the element and the clock. */
import {
	FEW,
	type GraphCamera,
	type GraphPoint,
	hullPad,
	LABEL_SLOTS,
	type LabelBox,
	LabelSpace,
	labelBox,
	radiusOf,
} from "./graph-geometry";
import { DOCUMENT_TYPES, type DocumentType, type GraphClusters, type GraphLink, type GraphModel } from "./graph-model";

export interface GraphColors {
	text: string;
	muted: string;
	accent: string;
	warning: string;
	canvas: string;
	raised: string;
	line: string;
	types: Record<DocumentType, string>;
	font: string;
}

export function graphColors(element: HTMLElement): GraphColors {
	const style = getComputedStyle(element);
	const token = (name: string, fallback: string) => style.getPropertyValue(name).trim() || fallback;
	const muted = token("--sc-text-muted", "#777");
	const types = Object.fromEntries(
		DOCUMENT_TYPES.map(type => [type, token(`--graph-${type}`, muted)]),
	) as GraphColors["types"];
	return {
		text: token("--sc-text", "#222"),
		muted,
		accent: token("--sc-accent", "#e76"),
		warning: token("--sc-warning", "#c80"),
		canvas: token("--sc-surface-canvas", "#fff"),
		raised: token("--sc-surface-popover", "#fff"),
		line: token("--sc-line-strong", "#8888"),
		types,
		font: style.fontFamily || "sans-serif",
	};
}

/** How clearly a node shows with a focus on another: itself and its neighbours, theirs, and the rest of the graph. */
const SHADES = [1, 1, 0.5] as const;
export const DIMMED = 0.1;
/** Without a focus, what a search, a type or a highlight leaves out. */
const LEFT_OUT = 0.14;

/**
 * Each node's clarity: `hops` from the focus (null without one), then what the person picked out (null for all). The
 * focus and its neighbours are clear either way: a found page is looked at with what it is linked to.
 */
export function shadesOf(count: number, hops: Int32Array | null, picked: ReadonlySet<number> | null): Float32Array {
	return Float32Array.from({ length: count }, (_, index) => {
		const hop = hops?.[index] ?? -1;
		const near = hops ? (SHADES[hop] ?? DIMMED) : 1;
		return picked && !picked.has(index) && (hop < 0 || hop > 1) ? Math.min(near, LEFT_OUT) : near;
	});
}

/** A name on its way in or out, and the side of its node it stands on. */
interface LabelFade {
	alpha: number;
	slot: number;
	wanted: boolean;
}
export type LabelFades = Map<number, LabelFade>;

export interface GraphScene {
	model: GraphModel;
	/** Nodes, the busiest first: names are given in this order. */
	order: Uint32Array;
	positions: Float32Array;
	camera: GraphCamera;
	colors: GraphColors;
	width: number;
	height: number;
	ratio: number;
	/** Each node's clarity in this picture, 0 to 1. */
	shades: Float32Array;
	/** The projects under their pages. */
	around: { clusters: GraphClusters; hulls: GraphPoint[][]; centres: Float32Array } | null;
	/** 1 from afar, where only projects are named and met; 0 near by. */
	far: number;
	/** The project under the pointer or the keyboard's focus, -1 for none. */
	project: number;
	/** The hovered or keyboard-focused node, the picked one and the open document's; -1 for none. */
	focus: number;
	selected: number;
	current: number;
	/** The distances of the rings of a radial layout around its centre. */
	rings: { centre: number; radii: number[] } | null;
	/** Nodes a highlight marks: they wear a ring and keep their names. */
	marked: ReadonlySet<number> | null;
	arrows: boolean;
	/** Names drawn, 1 as many as read well. */
	density: number;
	fades: LabelFades;
	/** Of a fade's way left, how much this picture goes. */
	pace: number;
	/** What a type is called, for the focused node's name. */
	typeName: (index: number) => string;
}

const LABEL_HEIGHT = 15;
/** The screen one name has to itself, in square pixels. */
const LABEL_AREA = 13_000;
/** One path of thousands of crossing lines costs far more to paint than the same lines in short paths. */
const PATH_LINKS = 8;
/** Clarity steps drawn: links and nodes of one step share a path. */
const STEPS = 8;
/** Past this many links between projects they stay bundled until pages are this large on screen. */
const ACROSS = 300;
const UNBUNDLED = 1.1;
const TURN = Math.PI * 2;
const MARGIN = 40;

const widths = new Map<string, number>();
function measured(context: CanvasRenderingContext2D, text: string): number {
	const key = `${context.font}\n${text}`;
	let width = widths.get(key);
	if (width === undefined) {
		if (widths.size > 20_000) widths.clear();
		width = context.measureText(text).width;
		widths.set(key, width);
	}
	return width;
}
const shortened = (title: string, most = 28) => (title.length > most ? `${title.slice(0, most - 1)}…` : title);

/** The point a link bends around, a little off its middle; null for one too short to show a bend. */
const BEND = 0.09;
const bendOf = (ax: number, ay: number, bx: number, by: number): GraphPoint | null =>
	Math.abs(bx - ax) + Math.abs(by - ay) < 36
		? null
		: { x: (ax + bx) / 2 - (by - ay) * BEND, y: (ay + by) / 2 + (bx - ax) * BEND };

/**
 * How far the links between two projects are drawn as one, 0 to 1. Hundreds of them across the whole picture tell
 * nothing apart and cost the most to paint, so a large graph shows them one by one only among pages of reading size.
 */
export function bundledOf(clusters: GraphClusters, far: number, scale: number): number {
	const across = clusters.model.links.reduce((sum, { count = 1 }) => sum + count, 0);
	return across > ACROSS ? Math.max(far, Math.min(1, (UNBUNDLED - scale) / 0.3)) : far;
}

/** Draws one picture; true while a name is still fading. */
export function drawGraph(context: CanvasRenderingContext2D, scene: GraphScene): boolean {
	const { model, positions, camera, colors, width, height, ratio, shades, around, far, focus, selected, current } =
		scene;
	const { scale } = camera;
	const { nodes, links } = model;
	context.setTransform(ratio, 0, 0, ratio, 0, 0);
	context.clearRect(0, 0, width, height);
	context.lineJoin = "round";
	context.textBaseline = "middle";
	const [left, top] = [width / 2 - camera.x * scale, height / 2 - camera.y * scale];
	const x = (index: number) => (positions[index * 2] ?? 0) * scale + left;
	const y = (index: number) => (positions[index * 2 + 1] ?? 0) * scale + top;
	const spot = focus >= 0 ? focus : selected;

	const visible = new Uint8Array(nodes.length);
	let seen = 0;
	for (let index = 0; index < nodes.length; index++) {
		const [ax, ay] = [x(index), y(index)];
		if (ax < -MARGIN || ay < -MARGIN || ax > width + MARGIN || ay > height + MARGIN) continue;
		visible[index] = 1;
		seen++;
	}
	const space = new LabelSpace();
	if (scene.rings) drawRings(context, scene, x, y);
	const bundled = around ? bundledOf(around.clusters, far, scale) : 0;
	if (around) drawProjects(context, scene, around, { left, top, bundled });

	// ── Links ──
	const step = (link: GraphLink) => Math.ceil(Math.min(shades[link.source] ?? 1, shades[link.target] ?? 1) * STEPS);
	const ways = new Map<string, GraphLink[]>();
	for (const link of links) {
		const { source, target } = link;
		if (link.twin || (!visible[source] && !visible[target])) continue;
		const lit = source === spot || target === spot;
		const across = around !== null && around.clusters.of[source] !== around.clusters.of[target];
		if (across && !lit && link.kind !== "supersedes" && bundled > 0.95) continue;
		const key = `${lit ? 1 : 0}${across ? 1 : 0}${step(link)}${link.kind}`;
		const way = ways.get(key);
		if (way) way.push(link);
		else ways.set(key, [link]);
	}
	// A dense graph draws each link fainter, so that together they stay as quiet as the links of a small one.
	const faint = Math.min(0.5, Math.max(0.2, 0.68 - Math.log10(Math.max(10, links.length)) * 0.14));
	const curved = seen < 1500;
	for (const [key, way] of [...ways].sort(([a], [b]) => (a < b ? -1 : 1))) {
		const lit = key[0] === "1";
		const across = key[1] === "1";
		const kind = way[0]?.kind ?? "link";
		const clear = Number(key[2]) / STEPS;
		context.setLineDash(kind === "missing" ? [3, 4] : []);
		context.strokeStyle = kind === "supersedes" ? colors.warning : lit ? colors.accent : colors.muted;
		context.globalAlpha =
			kind === "supersedes" ? 0.9 * clear : lit ? 0.85 : faint * clear * (across ? 0.75 * (1 - bundled) : 1);
		context.lineWidth = lit ? 1.5 : kind === "supersedes" ? 1.4 : 1;
		context.beginPath();
		way.forEach(({ source, target }, at) => {
			const [ax, ay, bx, by] = [x(source), y(source), x(target), y(target)];
			const bend = curved ? bendOf(ax, ay, bx, by) : null;
			context.moveTo(ax, ay);
			if (bend) context.quadraticCurveTo(bend.x, bend.y, bx, by);
			else context.lineTo(bx, by);
			if (at % PATH_LINKS === PATH_LINKS - 1) {
				context.stroke();
				context.beginPath();
			}
		});
		context.stroke();
		if (kind !== "supersedes" && !(scene.arrows && seen < 600)) continue;
		// A replacement points at the document it replaced.
		context.setLineDash([]);
		context.fillStyle = context.strokeStyle;
		context.globalAlpha = Math.min(1, context.globalAlpha * 1.6);
		context.beginPath();
		for (const { source, target } of way) {
			const [ax, ay, bx, by] = [x(source), y(source), x(target), y(target)];
			const from = (curved && bendOf(ax, ay, bx, by)) || { x: ax, y: ay };
			const angle = Math.atan2(by - from.y, bx - from.x);
			const gap = radiusOf(nodes[target], scale) + 2;
			const [tipX, tipY] = [bx - Math.cos(angle) * gap, by - Math.sin(angle) * gap];
			context.moveTo(tipX, tipY);
			for (const side of [-0.42, 0.42])
				context.lineTo(tipX - Math.cos(angle + side) * 7.5, tipY - Math.sin(angle + side) * 7.5);
			context.closePath();
		}
		context.fill();
	}
	context.setLineDash([]);

	// ── Pages: every fill of one colour and clarity is one path. ──
	const fills = new Map<string, number[]>();
	const hollow: number[] = [];
	for (let index = 0; index < nodes.length; index++) {
		const node = nodes[index];
		if (!node || !visible[index]) continue;
		if (node.kind === "missing" || node.status === "superseded" || node.status === "archived") {
			hollow.push(index);
			continue;
		}
		const key = `${Math.ceil((shades[index] ?? 1) * STEPS)}${node.type}`;
		const fill = fills.get(key);
		if (fill) fill.push(index);
		else fills.set(key, [index]);
	}
	const circle = (index: number, grown = 0) => {
		const radius = radiusOf(nodes[index], scale) + grown;
		const [ax, ay] = [x(index), y(index)];
		context.moveTo(ax + radius, ay);
		context.arc(ax, ay, radius, 0, TURN);
	};
	for (const [key, fill] of [...fills].sort(([a], [b]) => (a < b ? -1 : 1))) {
		const clear = Number(key[0]) / STEPS;
		if (seen < 400 && clear > 0.4) {
			// A thin gap between a page and the links that pass behind it.
			context.globalAlpha = 1;
			context.fillStyle = colors.canvas;
			context.beginPath();
			for (const index of fill) circle(index, 1.5);
			context.fill();
		}
		context.globalAlpha = clear;
		context.fillStyle = colors.types[key.slice(1) as DocumentType];
		context.beginPath();
		for (const index of fill) circle(index);
		context.fill();
	}
	context.lineWidth = 1.5;
	for (const index of hollow) {
		const node = nodes[index];
		if (!node) continue;
		const clear = shades[index] ?? 1;
		context.beginPath();
		circle(index);
		context.globalAlpha = Math.min(1, clear * 1.5);
		context.fillStyle = colors.canvas;
		context.fill();
		const wanted = node.kind === "missing" && scene.marked?.has(index);
		context.setLineDash(node.kind === "missing" ? [2.5, 2.5] : []);
		context.globalAlpha = clear;
		context.strokeStyle = wanted ? colors.warning : node.kind === "missing" ? colors.muted : colors.types[node.type];
		context.stroke();
	}
	context.setLineDash([]);

	const ring = (index: number, color: string, grown: number, wide: number, alpha: number) => {
		if (index < 0 || !visible[index]) return;
		context.beginPath();
		circle(index, grown);
		context.strokeStyle = color;
		context.globalAlpha = alpha;
		context.lineWidth = wide;
		context.stroke();
	};
	if (scene.marked && !(spot >= 0))
		for (const index of scene.marked) ring(index, colors.warning, 3.5, 1.5, shades[index] ?? 1);
	if (current !== selected) ring(current, colors.accent, 3, 1.5, Math.max(0.5, shades[current] ?? 1));
	if (focus !== selected) ring(focus, colors.text, 3, 1.5, 0.9);
	ring(selected, colors.accent, 6, 4, 0.22);
	ring(selected, colors.accent, 3.5, 2, 1);

	return drawNames(context, scene, { x, y, visible, seen, space, spot, left, top });
}

function drawRings(
	context: CanvasRenderingContext2D,
	{ rings, camera, colors }: GraphScene,
	x: (index: number) => number,
	y: (index: number) => number,
): void {
	if (!rings) return;
	context.lineWidth = 1;
	context.strokeStyle = colors.muted;
	rings.radii.forEach((radius, index) => {
		context.globalAlpha = index < 2 ? 0.26 : 0.12;
		context.setLineDash(index < 2 ? [] : [2, 5]);
		context.beginPath();
		context.arc(x(rings.centre), y(rings.centre), radius * camera.scale, 0, TURN);
		context.stroke();
	});
	context.setLineDash([]);
}

/** The path of an outline `pad` pixels outside the hull, round at its corners. */
function outline(context: CanvasRenderingContext2D, corners: readonly GraphPoint[], pad: number): void {
	context.beginPath();
	const [only] = corners;
	if (corners.length < 2) {
		if (only) context.arc(only.x, only.y, pad, 0, TURN);
		return;
	}
	corners.forEach((corner, index) => {
		const before = corners.at(index - 1) ?? corner;
		const after = corners[(index + 1) % corners.length] ?? corner;
		context.arc(
			corner.x,
			corner.y,
			pad,
			Math.atan2(before.x - corner.x, corner.y - before.y),
			Math.atan2(corner.x - after.x, after.y - corner.y),
		);
	});
	context.closePath();
}

function drawProjects(
	context: CanvasRenderingContext2D,
	{ camera, colors, project, focus, selected }: GraphScene,
	{ clusters, hulls, centres }: NonNullable<GraphScene["around"]>,
	{ left, top, bundled }: { left: number; top: number; bundled: number },
): void {
	const { nodes, links } = clusters.model;
	const { scale } = camera;
	const middle = (index: number): GraphPoint => ({
		x: (centres[index * 2] ?? 0) * scale + left,
		y: (centres[index * 2 + 1] ?? 0) * scale + top,
	});
	const quiet = project >= 0 || focus >= 0 || selected >= 0;
	if (bundled > 0.02) {
		// The links between two projects are one, as wide as they are many.
		for (const { source, target, count = 1 } of links) {
			const [a, b] = [middle(source), middle(target)];
			const bend = bendOf(a.x, a.y, b.x, b.y) ?? b;
			const lit = source === project || target === project;
			context.beginPath();
			context.moveTo(a.x, a.y);
			context.quadraticCurveTo(bend.x, bend.y, b.x, b.y);
			context.strokeStyle = lit ? colors.accent : colors.muted;
			context.globalAlpha = bundled * (lit ? 0.8 : quiet ? 0.1 : 0.26);
			context.lineWidth = Math.min(4, 1 + Math.log2(count) * 0.6);
			context.stroke();
		}
	}
	const pad = hullPad(scale);
	hulls.forEach((hull, index) => {
		const lit = index === project;
		if (!nodes[index]?.project && !lit) return;
		outline(
			context,
			hull.map(point => ({ x: point.x * scale + left, y: point.y * scale + top })),
			pad,
		);
		if (bundled > 0.02) {
			// The bundled links end at the outlines. Without them there is nothing to hide.
			context.globalAlpha = 1;
			context.fillStyle = colors.canvas;
			context.fill();
		}
		context.fillStyle = colors.muted;
		context.globalAlpha = lit ? 0.13 : 0.075;
		context.fill();
		context.strokeStyle = lit ? colors.accent : colors.muted;
		context.globalAlpha = lit ? 0.9 : 0.2;
		context.lineWidth = lit ? 1.5 : 1;
		context.stroke();
	});
}

interface Placing {
	x: (index: number) => number;
	y: (index: number) => number;
	visible: Uint8Array;
	seen: number;
	space: LabelSpace;
	/** The node the graph is lit around. */
	spot: number;
	left: number;
	top: number;
}

function drawNames(context: CanvasRenderingContext2D, scene: GraphScene, placing: Placing): boolean {
	const { model, camera, colors, width, height, shades, around, far, focus, selected, current, marked, fades } = scene;
	const { x, y, visible, seen, space, spot, left, top } = placing;
	const { nodes } = model;
	const { scale } = camera;
	const radius = (index: number) => radiusOf(nodes[index], scale);
	const nameFont = `500 11px ${colors.font}`;
	const pillFont = `600 12px ${colors.font}`;
	const pills = [...new Set([current, selected, focus])].filter(
		index => index >= 0 && visible[index] && (index !== current || far < 0.5 || index === spot),
	);
	context.textAlign = "left";

	// The focused nodes' names come first and always stand under their node.
	const pillBoxes = pills.map(index => {
		context.font = pillFont;
		const title = shortened(nodes[index]?.title ?? "", 40);
		const kind = index === spot ? scene.typeName(index) : "";
		const wide = measured(context, title);
		context.font = nameFont;
		const box = labelBox(
			0,
			x(index),
			y(index),
			radius(index) + 4,
			wide + 16 + (kind ? measured(context, kind) + 7 : 0),
			22,
		);
		// Kept whole at the picture's edges.
		const shift = Math.min(0, width - 4 - box.right) + Math.max(0, 4 - box.left);
		const lift = box.bottom > height - 4 ? -(22 + radius(index) * 2 + 16) : 0;
		const placed = {
			left: box.left + shift,
			right: box.right + shift,
			top: box.top + lift,
			bottom: box.bottom + lift,
		};
		space.take(placed);
		return { index, title, kind, wide, box: placed };
	});

	if (around) {
		const pad = hullPad(scale);
		const large = far > 0.5;
		const titleFont = `600 ${large ? 13 : 12}px ${colors.font}`;
		const ordered = around.clusters.model.nodes
			.map((node, index) => ({ node, index }))
			.filter(({ node, index }) => node.project || large || index === scene.project)
			.sort((a, b) => (b.node.count ?? 0) - (a.node.count ?? 0));
		for (const { node, index } of ordered) {
			const hull = around.hulls[index] ?? [];
			let [highest, lowest, near, wideX] = [Infinity, -Infinity, Infinity, -Infinity];
			for (const point of hull) {
				highest = Math.min(highest, point.y * scale + top);
				lowest = Math.max(lowest, point.y * scale + top);
				near = Math.min(near, point.x * scale + left);
				wideX = Math.max(wideX, point.x * scale + left);
			}
			if (highest - pad > height || lowest + pad < 0 || near - pad > width || wideX + pad < 0) continue;
			context.font = titleFont;
			const title = shortened(node.title, 32);
			const wide = measured(context, title);
			context.font = nameFont;
			const count = String(node.count ?? 0);
			const own = wide + measured(context, count) + 22;
			const middle = Math.min(
				Math.max(own / 2 + 6, (around.centres[index * 2] ?? 0) * scale + left),
				width - own / 2 - 6,
			);
			// On the outline's upper edge, within the picture while any of the project is.
			const spots = [Math.max(16, highest - pad - 2), lowest + pad + 2].map(at => ({
				left: middle - own / 2,
				right: middle + own / 2,
				top: at - 11,
				bottom: at + 11,
			}));
			const box = spots.find(spot => space.free(spot));
			if (!box) continue;
			space.take(box);
			const dim = spot >= 0 && !large ? 0.55 : 1;
			context.globalAlpha = 1;
			context.fillStyle = colors.canvas;
			roundRect(context, box, 11);
			context.fill();
			context.strokeStyle = index === scene.project ? colors.accent : colors.line;
			context.lineWidth = 1;
			context.stroke();
			context.globalAlpha = dim;
			const line = (box.top + box.bottom) / 2 + 0.5;
			context.font = titleFont;
			context.fillStyle = colors.text;
			context.fillText(title, box.left + 9, line);
			context.font = nameFont;
			context.fillStyle = colors.muted;
			context.fillText(count, box.left + 13 + wide, line);
		}
	}

	// A name never lies on another page, where few enough are on screen to tell them apart.
	const own = new Map<number, LabelBox>();
	if (seen < 500)
		for (let index = 0; index < nodes.length; index++) {
			if (!visible[index]) continue;
			const reach = radius(index);
			const [ax, ay] = [x(index), y(index)];
			const box = { left: ax - reach, right: ax + reach, top: ay - reach, bottom: ay + reach };
			own.set(index, box);
			space.take(box);
		}
	for (const fade of fades.values()) fade.wanted = false;
	const room = Math.ceil(((width * height) / LABEL_AREA) * scene.density);
	const most = seen <= FEW && scene.density >= 1 ? seen : room;
	const named = new Set(pills);
	context.font = nameFont;
	let given = 0;
	const name = (index: number) => {
		if (named.has(index) || !visible[index]) return;
		named.add(index);
		const wide = measured(context, shortened(nodes[index]?.title ?? "")) + 4;
		const known = fades.get(index);
		// The side it stood on first, so that a name does not jump while the view moves.
		for (let at = -1; at < LABEL_SLOTS; at++) {
			const slot = at < 0 ? known?.slot : at;
			if (slot === undefined) continue;
			const box = labelBox(slot, x(index), y(index), radius(index), wide, LABEL_HEIGHT);
			if (!space.free(box, own.get(index))) continue;
			space.take(box);
			if (known) Object.assign(known, { slot, wanted: true });
			else fades.set(index, { alpha: 0, slot, wanted: true });
			given++;
			return;
		}
	};
	if (scene.density > 0) {
		if (spot >= 0) for (const index of model.near[spot] ?? []) if (given < room * 1.5) name(index);
		if (marked) for (const index of marked) if (given < room * 1.5) name(index);
		if (far < 0.5)
			for (const index of scene.order) {
				if (given >= most) break;
				if ((shades[index] ?? 1) > 0.4) name(index);
			}
	}
	let fading = false;
	context.lineWidth = 3;
	context.strokeStyle = colors.canvas;
	for (const [index, fade] of fades) {
		const goal = fade.wanted ? 1 : 0;
		fade.alpha += (goal - fade.alpha) * scene.pace;
		if (Math.abs(goal - fade.alpha) < 0.03) fade.alpha = goal;
		else fading = true;
		if (fade.alpha === 0 && !fade.wanted) fades.delete(index);
		const node = nodes[index];
		if (!node || fade.alpha === 0 || !visible[index] || pills.includes(index)) continue;
		const title = shortened(node.title);
		const box = labelBox(fade.slot, x(index), y(index), radius(index), measured(context, title) + 4, LABEL_HEIGHT);
		context.globalAlpha = fade.alpha * Math.max(0.3, Math.min(1, (shades[index] ?? 1) * 1.4));
		const line = (box.top + box.bottom) / 2 + 0.5;
		context.strokeText(title, box.left + 2, line);
		const loud = node.degree > 4 || (spot >= 0 && model.near[spot]?.includes(index));
		context.fillStyle = loud ? colors.text : colors.muted;
		context.fillText(title, box.left + 2, line);
	}

	for (const { index, title, kind, wide, box } of pillBoxes) {
		context.globalAlpha = 1;
		roundRect(context, box, 7);
		context.fillStyle = colors.raised;
		context.fill();
		context.lineWidth = 1;
		context.strokeStyle = index === selected || index === current ? colors.accent : colors.line;
		context.stroke();
		const line = (box.top + box.bottom) / 2 + 0.5;
		context.font = pillFont;
		context.fillStyle = colors.text;
		context.fillText(title, box.left + 8, line);
		if (!kind) continue;
		context.font = nameFont;
		context.fillStyle = colors.muted;
		context.fillText(kind, box.left + 15 + wide, line);
	}
	return fading;
}

function roundRect(context: CanvasRenderingContext2D, { left, top, right, bottom }: LabelBox, radius: number): void {
	context.beginPath();
	context.roundRect(left, top, right - left, bottom - top, radius);
}
