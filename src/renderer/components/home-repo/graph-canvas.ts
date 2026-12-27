/** Draws the knowledge graph and answers what is under the pointer. No React: GraphCanvas.tsx owns the element. */
import type { GraphClusters, GraphModel, GraphNode } from "./graph-model";

export interface GraphCamera {
	/** Graph point at the middle of the canvas. */
	x: number;
	y: number;
	scale: number;
}

export interface GraphColors {
	text: string;
	muted: string;
	accent: string;
	warning: string;
	canvas: string;
	font: string;
}

export const SCALE = { min: 0.08, max: 5 } as const;
/** Every name shows from this zoom on, and in a small graph always; else only hubs and the focus are named. */
const LABEL_SCALE = 1.15;
const HUB = 5;
const LABEL_HEIGHT = 13;
/** Names tried in one picture, busiest pages first: outlined text is what costs a frame. */
const LABEL_LIMIT = 160;
const PATH_LINKS = 8;

/** Up to this many pages every page and its name fit: the clusters are drawn around them instead of for them. */
const FEW = 40;
/** Zoomed in this far past the whole graph, a cluster opens into its pages. */
export const OPEN_ZOOM = 1.6;
/** Whether the view is from so far that projects stand for their pages. */
export const clustered = (pages: number, scale: number, fit: number): boolean => pages > FEW && scale < fit * OPEN_ZOOM;

/** A page's or cluster's radius on screen. */
const radiusOf = (node: GraphNode | undefined, scale: number): number =>
	node?.kind === "cluster"
		? 12 + Math.min(36, Math.sqrt(node.count ?? 0) * 2.4)
		: (3.2 + Math.min(9, Math.sqrt(node?.degree ?? 0) * 1.7)) * Math.min(1.4, Math.max(0.55, Math.sqrt(scale)));

/** Where each cluster is: the middle of its pages, and how far they reach from it. */
export function clusterPlaces({ of, model }: GraphClusters, positions: Float32Array) {
	const centres = new Float32Array(model.nodes.length * 2);
	const reach = new Float32Array(model.nodes.length);
	const size = new Uint32Array(model.nodes.length);
	for (const group of of) size[group] = (size[group] ?? 0) + 1;
	for (let at = 0; at < positions.length; at++) {
		const axis = (of[at >> 1] ?? 0) * 2 + (at & 1);
		centres[axis] = (centres[axis] ?? 0) + (positions[at] ?? 0) / (size[axis >> 1] || 1);
	}
	of.forEach((group, index) => {
		const x = (positions[index * 2] ?? 0) - (centres[group * 2] ?? 0);
		const y = (positions[index * 2 + 1] ?? 0) - (centres[group * 2 + 1] ?? 0);
		reach[group] = Math.max(reach[group] ?? 0, Math.sqrt(x * x + y * y));
	});
	return { centres, reach };
}

export function graphColors(element: HTMLElement): GraphColors {
	const style = getComputedStyle(element);
	const token = (name: string, fallback: string) => style.getPropertyValue(name).trim() || fallback;
	return {
		text: token("--sc-text", "#222"),
		muted: token("--sc-text-muted", "#777"),
		accent: token("--sc-accent", "#e76"),
		warning: token("--sc-warning", "#c80"),
		canvas: token("--sc-surface-canvas", "#fff"),
		font: style.fontFamily || "sans-serif",
	};
}

export function fitCamera(positions: Float32Array, width: number, height: number): GraphCamera {
	let [left, right, top, bottom] = [Infinity, -Infinity, Infinity, -Infinity];
	for (let at = 0; at < positions.length; at += 2) {
		left = Math.min(left, positions[at] ?? 0);
		right = Math.max(right, positions[at] ?? 0);
		top = Math.min(top, positions[at + 1] ?? 0);
		bottom = Math.max(bottom, positions[at + 1] ?? 0);
	}
	if (left > right) return { x: 0, y: 0, scale: 1 };
	const scale = Math.min((width - 120) / Math.max(1, right - left), (height - 88) / Math.max(1, bottom - top), 2.4);
	return { x: (left + right) / 2, y: (top + bottom) / 2, scale: Math.max(SCALE.min, scale) };
}

/** The corners of the circles around the projects, for a view that shows them whole. */
export const clusterCorners = ({ centres, reach }: { centres: Float32Array; reach: Float32Array }): number[] =>
	[...reach].flatMap((far, index) => {
		const [x = 0, y = 0] = [centres[index * 2], centres[index * 2 + 1]];
		return [x - far, y - far, x + far, y + far];
	});

export function nodeAt(
	model: GraphModel,
	positions: Float32Array,
	camera: GraphCamera,
	point: { x: number; y: number },
	reach: number,
): number {
	let best = -1;
	let nearest = Infinity;
	for (let index = 0; index < model.nodes.length; index++) {
		const x = (positions[index * 2] ?? 0) - point.x;
		const y = (positions[index * 2 + 1] ?? 0) - point.y;
		const distance = Math.sqrt(x * x + y * y) * camera.scale - radiusOf(model.nodes[index], camera.scale);
		if (distance < nearest && distance < reach) {
			nearest = distance;
			best = index;
		}
	}
	return best;
}

export function drawGraph(
	context: CanvasRenderingContext2D,
	{
		model,
		positions,
		camera,
		colors,
		width,
		height,
		ratio,
		focus,
		current,
		around,
	}: {
		model: GraphModel;
		positions: Float32Array;
		camera: GraphCamera;
		colors: GraphColors;
		width: number;
		height: number;
		ratio: number;
		/** The hovered or keyboard-focused node, -1 for none. */
		focus: number;
		/** The open document's node, -1 when it is not drawn. */
		current: number;
		/** The projects to draw around their pages. */
		around: { clusters: GraphClusters; centres: Float32Array; reach: Float32Array } | null;
	},
): void {
	context.setTransform(ratio, 0, 0, ratio, 0, 0);
	context.clearRect(0, 0, width, height);
	const x = (index: number) => ((positions[index * 2] ?? 0) - camera.x) * camera.scale + width / 2;
	const y = (index: number) => ((positions[index * 2 + 1] ?? 0) - camera.y) * camera.scale + height / 2;
	const near = focus >= 0 ? new Set([focus, ...(model.near[focus] ?? [])]) : null;
	const radiusAt = (index: number) => radiusOf(model.nodes[index], camera.scale);
	const taken: { left: number; right: number; top: number }[] = [];
	context.textAlign = "center";
	context.textBaseline = "top";
	context.lineJoin = "round";
	if (around) {
		context.font = `600 11px ${colors.font}`;
		around.clusters.model.nodes.forEach(({ project, title }, index) => {
			if (!project) return;
			const left = ((around.centres[index * 2] ?? 0) - camera.x) * camera.scale + width / 2;
			const middle = ((around.centres[index * 2 + 1] ?? 0) - camera.y) * camera.scale + height / 2;
			const radius = (around.reach[index] ?? 0) * camera.scale + 30;
			context.beginPath();
			context.arc(left, middle, radius, 0, Math.PI * 2);
			context.fillStyle = colors.muted;
			context.globalAlpha = 0.08;
			context.fill();
			const top = Math.max(6, middle - radius + 6);
			if (top > middle + radius) return;
			const half = context.measureText(title).width / 2 + 3;
			taken.push({ left: left - half, right: left + half, top });
			context.globalAlpha = 1;
			context.fillText(title, left, top);
		});
	}
	const seen = (index: number) => {
		const [left, top] = [x(index), y(index)];
		return left > -40 && top > -40 && left < width + 40 && top < height + 40;
	};

	for (const kind of ["link", "missing", "supersedes"] as const) {
		for (const lit of [false, true]) {
			context.setLineDash(kind === "missing" ? [3, 3] : []);
			context.strokeStyle = kind === "supersedes" ? colors.warning : lit ? colors.accent : colors.muted;
			context.globalAlpha = lit ? 1 : near ? 0.14 : kind === "supersedes" ? 0.85 : 0.42;
			context.lineWidth = lit || kind === "supersedes" ? 1.5 : 1;
			context.beginPath();
			let drawn = 0;
			for (const { source, target, kind: own, count, twin } of model.links) {
				if (
					twin ||
					count ||
					own !== kind ||
					(source === focus || target === focus) !== lit ||
					(!seen(source) && !seen(target))
				)
					continue;
				context.moveTo(x(source), y(source));
				context.lineTo(x(target), y(target));
				// One path of thousands of crossing lines costs far more to paint than the same lines in short paths.
				if (++drawn % PATH_LINKS === 0) {
					context.stroke();
					context.beginPath();
				}
			}
			context.stroke();
		}
	}
	context.setLineDash([]);
	for (const { source, target, count } of model.links) {
		if (!count) continue;
		const lit = source === focus || target === focus;
		context.beginPath();
		context.moveTo(x(source), y(source));
		context.lineTo(x(target), y(target));
		context.strokeStyle = lit ? colors.accent : colors.muted;
		context.globalAlpha = lit ? 0.9 : near ? 0.14 : 0.42;
		context.lineWidth = Math.min(4, 1 + Math.log2(count) / 2);
		context.stroke();
	}
	// A replacement points at the document it replaced.
	context.fillStyle = colors.warning;
	for (const { source, target, kind } of model.links) {
		if (kind !== "supersedes" || !seen(target)) continue;
		const angle = Math.atan2(y(target) - y(source), x(target) - x(source));
		const gap = radiusAt(target) + 2;
		const [tipX, tipY] = [x(target) - Math.cos(angle) * gap, y(target) - Math.sin(angle) * gap];
		context.globalAlpha = near && source !== focus && target !== focus ? 0.2 : 1;
		context.beginPath();
		context.moveTo(tipX, tipY);
		context.lineTo(tipX - Math.cos(angle - 0.45) * 7, tipY - Math.sin(angle - 0.45) * 7);
		context.lineTo(tipX - Math.cos(angle + 0.45) * 7, tipY - Math.sin(angle + 0.45) * 7);
		context.fill();
	}

	const few = model.nodes.length <= FEW;
	const labels: number[] = [];
	for (let index = 0; index < model.nodes.length; index++) {
		const node = model.nodes[index];
		if (!node || !seen(index)) continue;
		const radius = radiusAt(index);
		context.globalAlpha = near && !near.has(index) ? 0.2 : 1;
		context.beginPath();
		context.arc(x(index), y(index), radius, 0, Math.PI * 2);
		const old = node.status === "superseded" || node.status === "archived";
		if (node.kind === "cluster") {
			// Opaque under its tint, so the links end at its edge even while it is dimmed.
			context.globalAlpha = 1;
			context.fillStyle = colors.canvas;
			context.fill();
			context.globalAlpha = near && !near.has(index) ? 0.2 : 1;
			context.fillStyle = index === focus ? colors.accent : colors.muted;
			context.globalAlpha *= 0.24;
			context.fill();
			context.globalAlpha = near && !near.has(index) ? 0.2 : 1;
			context.font = `600 11px ${colors.font}`;
			context.fillStyle = colors.text;
			context.fillText(String(node.count ?? 0), x(index), y(index) - 5);
		} else if (node.kind === "missing" || old) {
			context.fillStyle = colors.canvas;
			context.fill();
			context.setLineDash(node.kind === "missing" ? [2, 2] : []);
			context.strokeStyle = old ? colors.warning : colors.muted;
			context.lineWidth = 1.5;
			context.stroke();
			context.setLineDash([]);
		} else {
			context.fillStyle = index === current || index === focus ? colors.accent : colors.muted;
			context.fill();
		}
		if (index === current || index === focus) {
			context.beginPath();
			context.arc(x(index), y(index), radius + 3, 0, Math.PI * 2);
			context.strokeStyle = colors.accent;
			context.lineWidth = 1.5;
			context.stroke();
		}
		if (node.kind === "cluster") labels.push(index);
		else if (near ? near.has(index) : camera.scale >= LABEL_SCALE || few || index === current || node.degree >= HUB)
			labels.push(index);
	}

	context.font = `11px ${colors.font}`;
	context.globalAlpha = 1;
	const free = (box: { left: number; right: number; top: number }) =>
		!taken.some(
			other => box.left < other.right && box.right > other.left && Math.abs(box.top - other.top) < LABEL_HEIGHT,
		);
	const rank = (index: number) =>
		index === focus ? Infinity : index === current ? 1e6 : (model.nodes[index]?.degree ?? 0);
	for (const index of labels.sort((a, b) => rank(b) - rank(a)).slice(0, LABEL_LIMIT)) {
		const node = model.nodes[index];
		if (!node) continue;
		const label = node.title.length > 28 ? `${node.title.slice(0, 27)}…` : node.title;
		const half = context.measureText(label).width / 2 + 3;
		const radius = radiusAt(index);
		const at = (top: number) => ({ left: x(index) - half, right: x(index) + half, top });
		// Under its page, else over it; the busier page keeps its name where two would overlap.
		const box = [at(y(index) + radius + 4), at(y(index) - radius - LABEL_HEIGHT - 2)].find(free);
		if (!box) continue;
		taken.push(box);
		context.strokeStyle = colors.canvas;
		context.lineWidth = 3;
		context.strokeText(label, x(index), box.top);
		context.fillStyle = index === focus || index === current ? colors.text : colors.muted;
		context.fillText(label, x(index), box.top);
	}
}
