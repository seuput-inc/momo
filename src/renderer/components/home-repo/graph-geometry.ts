/** Where the graph is on screen: the camera, the projects' outlines and what lies under the pointer. No drawing. */
import type { GraphClusters, GraphModel, GraphNode } from "./graph-model";

export interface GraphPoint {
	x: number;
	y: number;
}
export interface GraphCamera {
	/** Graph point at the middle of the canvas. */
	x: number;
	y: number;
	scale: number;
}

export const SCALE = { min: 0.015, max: 5 } as const;
/** Up to this many pages every page and its name fit. */
export const FEW = 40;
/** Zoomed in this far past the whole graph, a project's pages are met one by one. */
export const OPEN_ZOOM = 1.6;
/** Whether the view is from so far that projects are met instead of their pages. */
export const clustered = (pages: number, scale: number, fit: number): boolean => pages > FEW && scale < fit * OPEN_ZOOM;

/** A page's radius on screen: a hub is up to four times an unlinked page. */
export const radiusOf = (node: GraphNode | undefined, scale: number): number =>
	(3.4 + Math.min(12, Math.sqrt(node?.degree ?? 0) * 1.9)) * Math.min(1.5, Math.max(0.42, scale ** 0.6));

/** The room between a project's outermost page and its outline, on screen. */
export const hullPad = (scale: number): number => 12 + 16 * Math.min(1.2, scale);

/** The middle of each cluster's pages. */
export function clusterCentres({ of, model }: GraphClusters, positions: Float32Array): Float32Array {
	const centres = new Float32Array(model.nodes.length * 2);
	const size = new Uint32Array(model.nodes.length);
	for (const group of of) size[group] = (size[group] ?? 0) + 1;
	for (let at = 0; at < positions.length; at++) {
		const axis = (of[at >> 1] ?? 0) * 2 + (at & 1);
		centres[axis] = (centres[axis] ?? 0) + (positions[at] ?? 0) / (size[axis >> 1] || 1);
	}
	return centres;
}

/** The corners of the smallest convex outline around the points, in the order the canvas turns (clockwise on screen). */
export function convexHull(points: readonly GraphPoint[]): GraphPoint[] {
	const sorted = [...points].sort((a, b) => a.x - b.x || a.y - b.y);
	if (sorted.length < 3) return sorted;
	const chain = (from: readonly GraphPoint[]) => {
		const line: GraphPoint[] = [];
		for (const point of from) {
			for (;;) {
				const [a, b] = [line.at(-2), line.at(-1)];
				if (!a || !b || (b.x - a.x) * (point.y - a.y) - (b.y - a.y) * (point.x - a.x) > 0) break;
				line.pop();
			}
			line.push(point);
		}
		return line.slice(0, -1);
	};
	return [...chain(sorted), ...chain(sorted.reverse())];
}

const RAYS = 48;
const TURN = Math.PI * 2;
/** An outline without corners that still holds the hull: its flat sides swell until each point is as far out as its neighbours. */
export function softened(hull: readonly GraphPoint[]): GraphPoint[] {
	if (hull.length < 3) return [...hull];
	const middle = { x: 0, y: 0 };
	for (const { x, y } of hull) {
		middle.x += x / hull.length;
		middle.y += y / hull.length;
	}
	const rays = Array.from({ length: RAYS }, (_, ray) => {
		const [dx, dy] = [Math.cos((ray * TURN) / RAYS), Math.sin((ray * TURN) / RAYS)];
		let reach = Infinity;
		hull.forEach((a, index) => {
			const b = hull[(index + 1) % hull.length] ?? a;
			const [nx, ny] = [b.y - a.y, a.x - b.x];
			const towards = dx * nx + dy * ny;
			if (towards > 1e-9) reach = Math.min(reach, ((a.x - middle.x) * nx + (a.y - middle.y) * ny) / towards);
		});
		return { dx, dy, reach: Number.isFinite(reach) ? reach : 0 };
	});
	let reach = rays.map(ray => ray.reach);
	for (let round = 0; round < 14; round++) {
		const last = reach;
		const at = (ray: number) => last[(ray + RAYS) % RAYS] ?? 0;
		reach = last.map((own, ray) =>
			Math.max(own, (at(ray - 2) + at(ray - 1) * 2 + at(ray + 1) * 2 + at(ray + 2)) / 6),
		);
	}
	// The hull's own corners may stand between two rays.
	return convexHull([
		...hull,
		...rays.map(({ dx, dy }, ray) => ({
			x: middle.x + dx * (reach[ray] ?? 0),
			y: middle.y + dy * (reach[ray] ?? 0),
		})),
	]);
}

/** Each cluster's outline in graph points; its members alone decide it. */
export function clusterHulls({ of, model }: GraphClusters, positions: Float32Array): GraphPoint[][] {
	const members: GraphPoint[][] = model.nodes.map(() => []);
	of.forEach((group, index) => {
		members[group]?.push({ x: positions[index * 2] ?? 0, y: positions[index * 2 + 1] ?? 0 });
	});
	return members.map(points => softened(convexHull(points)));
}

/** How far a point is from an outline; 0 inside it. */
export function hullDistance(hull: readonly GraphPoint[], { x, y }: GraphPoint): number {
	let nearest = Infinity;
	let inside = hull.length > 2;
	hull.forEach((a, index) => {
		const b = hull[(index + 1) % hull.length] ?? a;
		const [dx, dy] = [b.x - a.x, b.y - a.y];
		if (dx * (y - a.y) - dy * (x - a.x) < 0) inside = false;
		const along = Math.min(1, Math.max(0, ((x - a.x) * dx + (y - a.y) * dy) / (dx * dx + dy * dy || 1)));
		nearest = Math.min(nearest, Math.hypot(a.x + dx * along - x, a.y + dy * along - y));
	});
	return inside ? 0 : nearest;
}

/** The cluster under a graph point: the one whose outline holds it, the smaller of two. */
export function clusterAt(hulls: readonly (readonly GraphPoint[])[], camera: GraphCamera, point: GraphPoint): number {
	let best = -1;
	let nearest = hullPad(camera.scale) / camera.scale;
	hulls.forEach((hull, index) => {
		const distance = hullDistance(hull, point);
		if (distance < nearest || (distance === nearest && hull.length < (hulls[best]?.length ?? 0))) {
			nearest = distance;
			best = index;
		}
	});
	return best;
}

/** Shows everything between the positions, with `room` left free at the picture's edges. */
export function fitCamera(
	positions: Float32Array,
	width: number,
	height: number,
	room: { x: number; y: number } = { x: 120, y: 88 },
	least: number = SCALE.min,
): GraphCamera {
	let [left, right, top, bottom] = [Infinity, -Infinity, Infinity, -Infinity];
	for (let at = 0; at < positions.length; at += 2) {
		left = Math.min(left, positions[at] ?? 0);
		right = Math.max(right, positions[at] ?? 0);
		top = Math.min(top, positions[at + 1] ?? 0);
		bottom = Math.max(bottom, positions[at + 1] ?? 0);
	}
	if (left > right) return { x: 0, y: 0, scale: 1 };
	const scale = Math.min(
		(width - room.x) / Math.max(1, right - left),
		(height - room.y) / Math.max(1, bottom - top),
		2,
	);
	return { x: (left + right) / 2, y: (top + bottom) / 2, scale: Math.max(least, scale) };
}

/** The view on the way from one camera to another: the zoom keeps its pace, and one point stays still while it runs. */
export function between(from: GraphCamera, to: GraphCamera, share: number): GraphCamera {
	if (share >= 1) return to;
	const scale = from.scale * (to.scale / from.scale) ** share;
	const zooms = Math.abs(Math.log(to.scale / from.scale)) > 0.02;
	const moved = zooms ? (1 / scale - 1 / from.scale) / (1 / to.scale - 1 / from.scale) : share;
	return { x: from.x + (to.x - from.x) * moved, y: from.y + (to.y - from.y) * moved, scale };
}
export const cubicOut = (share: number): number => 1 - (1 - Math.min(1, Math.max(0, share))) ** 3;

export function nodeAt(
	model: GraphModel,
	positions: Float32Array,
	camera: GraphCamera,
	point: GraphPoint,
	reach: number,
	/** Whether a node can be met at all. */
	open: (index: number) => boolean = () => true,
): number {
	let best = -1;
	let nearest = Infinity;
	for (let index = 0; index < model.nodes.length; index++) {
		const x = (positions[index * 2] ?? 0) - point.x;
		const y = (positions[index * 2 + 1] ?? 0) - point.y;
		const distance = Math.sqrt(x * x + y * y) * camera.scale - radiusOf(model.nodes[index], camera.scale);
		if (distance < nearest && distance < reach && open(index)) {
			nearest = distance;
			best = index;
		}
	}
	return best;
}

export interface LabelBox {
	left: number;
	top: number;
	right: number;
	bottom: number;
}
const meets = (a: LabelBox, b: LabelBox) =>
	a.left < b.right && a.right > b.left && a.top < b.bottom && a.bottom > b.top;

/** The screen's taken places in cells, so that a name asks only what is near it. */
export class LabelSpace {
	readonly #cells = new Map<number, LabelBox[]>();
	static readonly #CELL = 64;

	#each(box: LabelBox, visit: (key: number) => boolean): boolean {
		const cell = LabelSpace.#CELL;
		for (let x = Math.floor(box.left / cell); x <= Math.floor(box.right / cell); x++)
			for (let y = Math.floor(box.top / cell); y <= Math.floor(box.bottom / cell); y++)
				if (visit(x * 4096 + y)) return true;
		return false;
	}

	take(box: LabelBox): void {
		this.#each(box, key => {
			const taken = this.#cells.get(key);
			if (taken) taken.push(box);
			else this.#cells.set(key, [box]);
			return false;
		});
	}

	free(box: LabelBox, own?: LabelBox): boolean {
		return !this.#each(box, key => this.#cells.get(key)?.some(other => other !== own && meets(box, other)) === true);
	}
}

const LABEL_GAP = 4;
/** Where a name may stand: under its node, over it, right or left of it. */
export function labelBox(slot: number, x: number, y: number, radius: number, width: number, height: number): LabelBox {
	const [half, away] = [width / 2, radius + LABEL_GAP];
	const left = slot < 2 ? x - half : slot === 2 ? x + away : x - away - width;
	const top = slot === 0 ? y + away : slot === 1 ? y - away - height : y - height / 2;
	return { left, top, right: left + width, bottom: top + height };
}
export const LABEL_SLOTS = 4;
