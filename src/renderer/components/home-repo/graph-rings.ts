/**
 * Places a graph in rings around one node: its neighbours nearest, theirs behind them, each beside the node that led to
 * it so that links stay short. `radial` draws the whole graph that way, `cluster` each project, packed side by side.
 */
import type { GraphLayoutInput } from "./graph-layout";

const FULL = Math.PI * 2;
const GOLDEN_ANGLE = Math.PI * (3 - Math.sqrt(5));

interface Measure {
	/** From one ring of hops to the next, between the rows of a crowded one, and between two nodes of a row. */
	hop: number;
	row: number;
	apart: number;
}
const RADIAL: Measure = { hop: 96, row: 34, apart: 40 };
const CLUSTER: Measure = { hop: 34, row: 24, apart: 26 };
const CLUSTER_GAP = 76;

const scaled = ({ hop, row, apart }: Measure, by: number): Measure => ({
	hop: hop * by,
	row: row * by,
	apart: apart * by,
});

function neighbours(count: number, links: Uint32Array, groups?: Uint32Array): number[][] {
	const near: number[][] = Array.from({ length: count }, () => []);
	for (let at = 0; at < links.length; at += 2) {
		const [source = 0, target = 0] = [links[at], links[at + 1]];
		if (groups && groups[source] !== groups[target]) continue;
		near[source]?.push(target);
		near[target]?.push(source);
	}
	return near;
}

/** The angles nearest to the wanted ones (ascending) that keep `apart` between neighbours, all the way around. */
export function spreadAngles(wanted: readonly number[], apart: number): number[] {
	const count = wanted.length;
	const even = () => wanted.map((_, index) => (wanted[0] ?? 0) + (index * FULL) / count);
	if (count * apart >= FULL) return even();
	// Pool neighbours that would meet and give each pool the mean of what it wants.
	const pools: { sum: number; size: number }[] = [];
	wanted.forEach((angle, index) => {
		let pool = { sum: angle - index * apart, size: 1 };
		for (let last = pools.at(-1); last && last.sum / last.size > pool.sum / pool.size; last = pools.at(-1)) {
			pool = { sum: last.sum + pool.sum, size: last.size + pool.size };
			pools.pop();
		}
		pools.push(pool);
	});
	const angles = pools.flatMap(({ sum, size }) => Array.from({ length: size }, () => sum / size));
	for (let index = 0; index < count; index++) angles[index] = (angles[index] ?? 0) + index * apart;
	return (angles.at(-1) ?? 0) - (angles[0] ?? 0) > FULL - apart ? even() : angles;
}

/** Every node `start` leads to, nearest first, with the one that led to it. */
function reachedFrom(start: number, near: readonly (readonly number[])[]): Map<number, number> {
	const parent = new Map([[start, start]]);
	// A map goes on to the entries added while it is walked.
	for (const node of parent.keys())
		for (const other of near[node] ?? []) if (!parent.has(other)) parent.set(other, node);
	return parent;
}

/** The node `start` leads to whose busiest side is the lightest: the rings around it fill evenly. */
export function balanced(start: number, near: readonly (readonly number[])[]): number {
	const parent = reachedFrom(start, near);
	const weight = new Map<number, number>();
	const heaviest = new Map<number, number>();
	let best = { node: start, side: Number.POSITIVE_INFINITY };
	for (const [node, up] of [...parent].reverse()) {
		const own = (weight.get(node) ?? 0) + 1;
		const side = Math.max(heaviest.get(node) ?? 0, parent.size - own);
		if (side <= best.side) best = { node, side };
		weight.set(up, (weight.get(up) ?? 0) + own);
		heaviest.set(up, Math.max(heaviest.get(up) ?? 0, own));
	}
	return best.node;
}

/** Rows of nodes from `radius` outwards, evenly around; returns how far the last one is. */
function placeRows(places: Float32Array, nodes: readonly number[], from: number, { row, apart }: Measure): number {
	let radius = from;
	for (let at = 0; at < nodes.length; ) {
		radius += row;
		const own = nodes.slice(at, at + Math.max(1, Math.floor((FULL * radius) / apart)));
		own.forEach((node, index) => {
			const turn = (index * FULL) / own.length - Math.PI / 2;
			places[node * 2] = Math.cos(turn) * radius;
			places[node * 2 + 1] = Math.sin(turn) * radius;
		});
		at += own.length;
	}
	return radius;
}

/** Writes the places of what `root` leads to, itself at the origin; returns those nodes and how far the outermost is. */
function placeRings(
	places: Float32Array,
	root: number,
	near: readonly (readonly number[])[],
	{ hop, row, apart }: Measure,
): { nodes: number[]; radius: number } {
	const parent = new Map<number, number>([[root, root]]);
	const rings: number[][] = [[root]];
	for (let ring: number[] = [root]; ring.length > 0; ) {
		const next: number[] = [];
		for (const node of ring)
			for (const other of near[node] ?? []) {
				if (parent.has(other)) continue;
				parent.set(other, node);
				next.push(other);
			}
		if (next.length > 0) rings.push(next);
		ring = next;
	}
	const nodes = rings.flat();
	// How much hangs on each node: a busy branch gets the wider part of the circle, and its nodes stay within it.
	const weight = new Map<number, number>();
	for (const node of nodes.slice(1).reverse()) {
		const own = (weight.get(node) ?? 0) + 1;
		weight.set(node, own);
		const up = parent.get(node) ?? root;
		weight.set(up, (weight.get(up) ?? 0) + own);
	}
	const share = (node: number) => (weight.get(node) ?? 1) ** 0.85;
	const wedge = new Map<number, { from: number; wide: number }>([[root, { from: -Math.PI / 2, wide: FULL }]]);
	places[root * 2] = 0;
	places[root * 2 + 1] = 0;
	let radius = 0;
	for (const ring of rings.slice(1)) {
		const shares = new Map<number, number>();
		for (const node of ring) {
			const up = parent.get(node) ?? root;
			shares.set(up, (shares.get(up) ?? 0) + share(node));
		}
		const used = new Map<number, number>();
		const wanted = ring.map(node => {
			const up = parent.get(node) ?? root;
			const { from, wide } = wedge.get(up) ?? { from: 0, wide: 0 };
			const before = used.get(up) ?? 0;
			const own = (share(node) / (shares.get(up) || 1)) * wide;
			used.set(up, before + own);
			wedge.set(node, { from: from + before, wide: own });
			return { node, angle: from + before + own / 2 };
		});
		wanted.sort((a, b) => a.angle - b.angle);
		radius += hop;
		const rows = Math.ceil(wanted.length / Math.max(1, Math.floor((FULL * radius) / apart)));
		for (let at = 0; at < rows; at++) {
			if (at > 0) radius += row;
			const own = wanted.filter((_, index) => index % rows === at);
			const angles = spreadAngles(
				own.map(({ angle }) => angle),
				apart / radius,
			);
			own.forEach(({ node }, index) => {
				const turn = angles[index] ?? 0;
				places[node * 2] = Math.cos(turn) * radius;
				places[node * 2 + 1] = Math.sin(turn) * radius;
			});
		}
	}
	return { nodes, radius };
}

interface Disc {
	nodes: readonly number[];
	radius: number;
}
/** Moves discs, the largest first, each as near to the middle as there is room; returns how far they reach. */
function pack(places: Float32Array, discs: readonly Disc[], gap: number, wideness = 1): number {
	const packed: { x: number; y: number; radius: number }[] = [];
	let reach = 0;
	let step = 0;
	let last = 0;
	for (const { nodes, radius } of [...discs].sort((a, b) => b.radius - a.radius)) {
		// Discs of one size fill up from where the last one found room.
		if (radius !== last) step = 0;
		last = radius;
		let spot = { x: 0, y: 0 };
		for (; ; step++) {
			const away = Math.max(6, radius / 5) * Math.sqrt(step);
			const turn = step * GOLDEN_ANGLE;
			spot = { x: Math.cos(turn) * away * wideness, y: (Math.sin(turn) * away) / wideness };
			if (packed.every(other => Math.hypot(other.x - spot.x, other.y - spot.y) >= other.radius + radius + gap))
				break;
		}
		packed.push({ ...spot, radius });
		reach = Math.max(reach, Math.hypot(spot.x, spot.y) + radius);
		for (const node of nodes) {
			places[node * 2] = (places[node * 2] ?? 0) + spot.x;
			places[node * 2 + 1] = (places[node * 2 + 1] ?? 0) + spot.y;
		}
	}
	return reach;
}

export function radialTargets({ count, links, centre = 0 }: GraphLayoutInput, distance: number): Float32Array {
	const places = new Float32Array(count * 2);
	if (count === 0) return places;
	const measure = scaled(RADIAL, distance);
	const { nodes, radius } = placeRings(places, Math.min(centre, count - 1), neighbours(count, links), measure);
	const reached = new Set(nodes);
	// What nothing leads to stands outside.
	const alone = Array.from({ length: count }, (_, index) => index).filter(node => !reached.has(node));
	placeRows(places, alone, radius + measure.hop, measure);
	return places;
}

export function clusterTargets(
	{ count, links, groups }: GraphLayoutInput,
	distance: number,
	wideness: number,
): Float32Array {
	const places = new Float32Array(count * 2);
	const near = neighbours(count, links, groups);
	const measure = scaled(CLUSTER, distance);
	const members = new Map<number, number[]>();
	for (let index = 0; index < count; index++) {
		const group = groups?.[index] ?? 0;
		const own = members.get(group);
		if (own) own.push(index);
		else members.set(group, [index]);
	}
	const projects = [...members.values()].map((nodes): Disc => {
		// Each set of linked pages is a disc around its middle one; the unlinked pages stand around them all.
		const placed = new Set<number>();
		const discs: Disc[] = [];
		for (const node of [...nodes].sort((a, b) => (near[b]?.length ?? 0) - (near[a]?.length ?? 0) || a - b)) {
			if (placed.has(node) || !near[node]?.length) continue;
			const disc = placeRings(places, balanced(node, near), near, measure);
			for (const own of disc.nodes) placed.add(own);
			discs.push(disc);
		}
		const alone = nodes.filter(node => !placed.has(node));
		const reach = pack(places, discs, measure.hop);
		// One page alone is the middle itself.
		if (nodes.length === 1) return { nodes, radius: 0 };
		return { nodes, radius: placeRows(places, alone, reach, measure) };
	});
	pack(places, projects, CLUSTER_GAP, wideness);
	return places;
}
