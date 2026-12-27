/**
 * Force layout of the knowledge graph on flat arrays: springs along links, repulsion within a grid of cells and a pull
 * to the centre. No randomness, so one graph always settles the same way. Runs in graph.worker.ts, and on the page
 * where a worker cannot start.
 */
export interface GraphLayout {
	/** x, y by node. */
	readonly positions: Float32Array;
	/** One step; false once the graph rests. */
	tick(): boolean;
	/** Holds a node under the pointer, or lets it go with null. */
	hold(index: number, at: { x: number; y: number } | null): void;
}

export interface GraphLayoutInput {
	count: number;
	/** Source, target by link. */
	links: Uint32Array;
	/** Each node's cluster: its members stay together, and apart from the others. */
	groups?: Uint32Array;
	/** Where the nodes were, kept when the filter changes; NaN for a new one. */
	positions?: Float32Array;
}

const LINK_LENGTH = 84;
const REPULSION = 520;
const REACH = 380;
const GRAVITY = 0.07;
const COOLING = 0.977;
const REST = 0.004;
/** How strongly a cluster holds its members, and how little a link between two clusters does. */
const COHESION = 0.25;
const CROSS_LINK = 0.04;
const CLUSTER_GAP = 90;
const GOLDEN_ANGLE = Math.PI * (3 - Math.sqrt(5));

export function createGraphLayout({ count, links, groups, positions: before }: GraphLayoutInput): GraphLayout {
	const positions = new Float32Array(count * 2);
	const speed = new Float32Array(count * 2);
	const degree = new Uint32Array(count);
	for (const index of links) degree[index] = (degree[index] ?? 0) + 1;
	const spiral = (at: number, step: number): [number, number] => {
		const radius = step * Math.sqrt(at + 0.5);
		return [radius * Math.cos(at * GOLDEN_ANGLE), radius * Math.sin(at * GOLDEN_ANGLE)];
	};
	const clusters = groups ? groups.reduce((most, group) => Math.max(most, group + 1), 0) : 0;
	const size = new Uint32Array(clusters);
	const wide = 24 * Math.sqrt(count) + CLUSTER_GAP;
	for (let index = 0; index < count; index++) {
		const group = groups?.[index];
		// A cluster starts as a spiral of its own, so its members never have to cross the others to meet.
		const [startX, startY] = group === undefined ? spiral(index, 24) : spiral(size[group] ?? 0, 24);
		const [groupX, groupY] = group === undefined ? [0, 0] : spiral(group, wide);
		if (group !== undefined) size[group] = (size[group] ?? 0) + 1;
		const x = before?.[index * 2] ?? Number.NaN;
		const y = before?.[index * 2 + 1] ?? Number.NaN;
		positions[index * 2] = Number.isFinite(x) ? x : startX + groupX;
		positions[index * 2 + 1] = Number.isFinite(y) ? y : startY + groupY;
	}
	let alpha = 1;
	let held: { index: number; x: number; y: number } | null = null;

	const repel = () => {
		const cells = new Map<number, number[]>();
		const column = (value: number) => Math.floor(value / REACH);
		const key = (x: number, y: number) => (x + 32768) * 65536 + (y + 32768);
		for (let index = 0; index < count; index++) {
			const cell = key(column(positions[index * 2] ?? 0), column(positions[index * 2 + 1] ?? 0));
			const members = cells.get(cell);
			if (members) members.push(index);
			else cells.set(cell, [index]);
		}
		for (let index = 0; index < count; index++) {
			const x = positions[index * 2] ?? 0;
			const y = positions[index * 2 + 1] ?? 0;
			for (let dx = -1; dx <= 1; dx++)
				for (let dy = -1; dy <= 1; dy++) {
					const members = cells.get(key(column(x) + dx, column(y) + dy));
					if (!members) continue;
					// A crowded cell is sampled: every node still feels its pressure, at a bounded cost per step.
					const stride = Math.max(1, Math.ceil(members.length / 48));
					for (let at = index % stride; at < members.length; at += stride) {
						const other = members[at] ?? index;
						if (other === index) continue;
						let ox = x - (positions[other * 2] ?? 0);
						let oy = y - (positions[other * 2 + 1] ?? 0);
						if (ox === 0 && oy === 0) {
							ox = index < other ? -0.5 : 0.5;
							oy = 0.1;
						}
						const distance = ox * ox + oy * oy;
						if (distance > REACH * REACH) continue;
						const push = (REPULSION * alpha * stride) / Math.max(distance, 36);
						speed[index * 2] = (speed[index * 2] ?? 0) + ox * push;
						speed[index * 2 + 1] = (speed[index * 2 + 1] ?? 0) + oy * push;
					}
				}
		}
	};

	const pull = () => {
		for (let at = 0; at < links.length; at += 2) {
			const source = links[at] ?? 0;
			const target = links[at + 1] ?? 0;
			const x = (positions[target * 2] ?? 0) - (positions[source * 2] ?? 0);
			const y = (positions[target * 2 + 1] ?? 0) - (positions[source * 2 + 1] ?? 0);
			const length = Math.sqrt(x * x + y * y) || 1;
			const degrees = (degree[source] ?? 1) + (degree[target] ?? 1);
			// A page with many links does not collapse onto its neighbours: each of its links pulls less.
			const cross = groups && groups[source] !== groups[target] ? CROSS_LINK : 1;
			const force =
				(((length - LINK_LENGTH) / length) * alpha * cross) / Math.min(degree[source] ?? 1, degree[target] ?? 1);
			// The busier end moves less, so a hub keeps its place.
			const share = (degree[source] ?? 1) / degrees;
			speed[target * 2] = (speed[target * 2] ?? 0) - x * force * share;
			speed[target * 2 + 1] = (speed[target * 2 + 1] ?? 0) - y * force * share;
			speed[source * 2] = (speed[source * 2] ?? 0) + x * force * (1 - share);
			speed[source * 2 + 1] = (speed[source * 2 + 1] ?? 0) + y * force * (1 - share);
		}
	};

	const centre = new Float32Array(clusters * 2);
	const spread = new Float32Array(clusters);
	const shift = new Float32Array(clusters * 2);
	const gather = () => {
		if (!groups) return;
		centre.fill(0);
		spread.fill(0);
		shift.fill(0);
		for (let at = 0; at < positions.length; at++) {
			const axis = (groups[at >> 1] ?? 0) * 2 + (at & 1);
			centre[axis] = (centre[axis] ?? 0) + (positions[at] ?? 0) / (size[axis >> 1] || 1);
		}
		for (let at = 0; at < positions.length; at++) {
			const group = groups[at >> 1] ?? 0;
			const away = (positions[at] ?? 0) - (centre[group * 2 + (at & 1)] ?? 0);
			spread[group] = (spread[group] ?? 0) + (away * away) / (size[group] || 1);
			speed[at] = (speed[at] ?? 0) - away * COHESION * alpha;
		}
		for (let a = 1; a < clusters; a++)
			for (let b = 0; b < a; b++) {
				const x = (centre[a * 2] ?? 0) - (centre[b * 2] ?? 0);
				const y = (centre[a * 2 + 1] ?? 0) - (centre[b * 2 + 1] ?? 0);
				const distance = Math.sqrt(x * x + y * y) || 1;
				const room = (Math.sqrt(spread[a] ?? 0) + Math.sqrt(spread[b] ?? 0)) * 2.1 + CLUSTER_GAP;
				if (distance >= room) continue;
				const push = ((room - distance) / distance) * 0.8 * alpha;
				// The larger cluster gives way less.
				const share = (size[b] ?? 1) / ((size[a] ?? 1) + (size[b] ?? 1));
				shift[a * 2] = (shift[a * 2] ?? 0) + x * push * share;
				shift[a * 2 + 1] = (shift[a * 2 + 1] ?? 0) + y * push * share;
				shift[b * 2] = (shift[b * 2] ?? 0) - x * push * (1 - share);
				shift[b * 2 + 1] = (shift[b * 2 + 1] ?? 0) - y * push * (1 - share);
			}
		for (let at = 0; at < speed.length; at++)
			speed[at] = (speed[at] ?? 0) + (shift[(groups[at >> 1] ?? 0) * 2 + (at & 1)] ?? 0);
	};

	return {
		positions,
		tick() {
			if (count === 0 || (alpha < REST && !held)) return false;
			alpha = held ? Math.max(alpha * COOLING, 0.12) : alpha * COOLING;
			repel();
			pull();
			gather();
			for (let at = 0; at < positions.length; at++) {
				const moved = ((speed[at] ?? 0) - (positions[at] ?? 0) * GRAVITY * alpha) * 0.55;
				const step = Math.max(-40, Math.min(40, moved));
				speed[at] = step;
				positions[at] = (positions[at] ?? 0) + step;
			}
			if (held) {
				positions[held.index * 2] = held.x;
				positions[held.index * 2 + 1] = held.y;
				speed[held.index * 2] = 0;
				speed[held.index * 2 + 1] = 0;
			}
			return true;
		},
		hold(index, at) {
			held = at && { index, ...at };
			alpha = Math.max(alpha, at ? 0.3 : 0.12);
		},
	};
}
