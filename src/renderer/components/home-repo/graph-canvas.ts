/** Draws the knowledge graph and answers what is under the pointer. No React: GraphCanvas.tsx owns the element. */
import type { GraphModel } from "./graph-model";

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

export const nodeRadius = (degree: number): number => 3.2 + Math.min(9, Math.sqrt(degree) * 1.7);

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
		const distance = Math.sqrt(x * x + y * y) - nodeRadius(model.nodes[index]?.degree ?? 0);
		if (distance < nearest && distance * camera.scale < reach) {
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
	},
): void {
	context.setTransform(ratio, 0, 0, ratio, 0, 0);
	context.clearRect(0, 0, width, height);
	const x = (index: number) => ((positions[index * 2] ?? 0) - camera.x) * camera.scale + width / 2;
	const y = (index: number) => ((positions[index * 2 + 1] ?? 0) - camera.y) * camera.scale + height / 2;
	const near = focus >= 0 ? new Set([focus, ...(model.near[focus] ?? [])]) : null;
	const zoom = Math.min(1.4, Math.max(0.55, Math.sqrt(camera.scale)));
	const seen = (index: number) => {
		const [left, top] = [x(index), y(index)];
		return left > -40 && top > -40 && left < width + 40 && top < height + 40;
	};

	for (const kind of ["link", "missing", "supersedes"] as const) {
		for (const lit of [false, true]) {
			context.beginPath();
			for (const { source, target, kind: own } of model.links) {
				if (own !== kind || (source === focus || target === focus) !== lit || (!seen(source) && !seen(target)))
					continue;
				context.moveTo(x(source), y(source));
				context.lineTo(x(target), y(target));
			}
			context.setLineDash(kind === "missing" ? [3, 3] : []);
			context.strokeStyle = kind === "supersedes" ? colors.warning : lit ? colors.accent : colors.muted;
			context.globalAlpha = lit ? 1 : near ? 0.14 : kind === "supersedes" ? 0.85 : 0.42;
			context.lineWidth = lit || kind === "supersedes" ? 1.5 : 1;
			context.stroke();
		}
	}
	context.setLineDash([]);
	// A replacement points at the document it replaced.
	context.fillStyle = colors.warning;
	for (const { source, target, kind } of model.links) {
		if (kind !== "supersedes" || !seen(target)) continue;
		const angle = Math.atan2(y(target) - y(source), x(target) - x(source));
		const gap = nodeRadius(model.nodes[target]?.degree ?? 0) * zoom + 2;
		const [tipX, tipY] = [x(target) - Math.cos(angle) * gap, y(target) - Math.sin(angle) * gap];
		context.globalAlpha = near && source !== focus && target !== focus ? 0.2 : 1;
		context.beginPath();
		context.moveTo(tipX, tipY);
		context.lineTo(tipX - Math.cos(angle - 0.45) * 7, tipY - Math.sin(angle - 0.45) * 7);
		context.lineTo(tipX - Math.cos(angle + 0.45) * 7, tipY - Math.sin(angle + 0.45) * 7);
		context.fill();
	}

	const few = model.nodes.length <= 40;
	const labels: number[] = [];
	for (let index = 0; index < model.nodes.length; index++) {
		const node = model.nodes[index];
		if (!node || !seen(index)) continue;
		const radius = nodeRadius(node.degree) * zoom;
		context.globalAlpha = near && !near.has(index) ? 0.2 : 1;
		context.beginPath();
		context.arc(x(index), y(index), radius, 0, Math.PI * 2);
		const old = node.status === "superseded" || node.status === "archived";
		if (node.kind === "missing" || old) {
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
		if (near ? near.has(index) : camera.scale >= LABEL_SCALE || few || index === current || node.degree >= HUB)
			labels.push(index);
	}

	context.font = `11px ${colors.font}`;
	context.textAlign = "center";
	context.textBaseline = "top";
	context.lineJoin = "round";
	context.globalAlpha = 1;
	const taken: { left: number; right: number; top: number }[] = [];
	const free = (box: { left: number; right: number; top: number }) =>
		!taken.some(
			other => box.left < other.right && box.right > other.left && Math.abs(box.top - other.top) < LABEL_HEIGHT,
		);
	const rank = (index: number) =>
		index === focus ? Infinity : index === current ? 1e6 : (model.nodes[index]?.degree ?? 0);
	for (const index of labels.sort((a, b) => rank(b) - rank(a))) {
		const node = model.nodes[index];
		if (!node) continue;
		const label = node.title.length > 28 ? `${node.title.slice(0, 27)}…` : node.title;
		const half = context.measureText(label).width / 2 + 3;
		const radius = nodeRadius(node.degree) * zoom;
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
