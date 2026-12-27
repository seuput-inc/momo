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
	/** Where the nodes were, kept when the filter changes; NaN for a new one. */
	positions?: Float32Array;
}

const LINK_LENGTH = 84;
const REPULSION = 520;
const REACH = 380;
const GRAVITY = 0.07;
const COOLING = 0.977;
const REST = 0.004;
const GOLDEN_ANGLE = Math.PI * (3 - Math.sqrt(5));

export function createGraphLayout({ count, links, positions: before }: GraphLayoutInput): GraphLayout {
	const positions = new Float32Array(count * 2);
	const speed = new Float32Array(count * 2);
	const degree = new Uint32Array(count);
	for (const index of links) degree[index] = (degree[index] ?? 0) + 1;
	for (let index = 0; index < count; index++) {
		const radius = 24 * Math.sqrt(index + 0.5);
		const x = before?.[index * 2] ?? Number.NaN;
		const y = before?.[index * 2 + 1] ?? Number.NaN;
		positions[index * 2] = Number.isFinite(x) ? x : radius * Math.cos(index * GOLDEN_ANGLE);
		positions[index * 2 + 1] = Number.isFinite(y) ? y : radius * Math.sin(index * GOLDEN_ANGLE);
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
			const force = (((length - LINK_LENGTH) / length) * alpha) / Math.min(degree[source] ?? 1, degree[target] ?? 1);
			// The busier end moves less, so a hub keeps its place.
			const share = (degree[source] ?? 1) / degrees;
			speed[target * 2] = (speed[target * 2] ?? 0) - x * force * share;
			speed[target * 2 + 1] = (speed[target * 2 + 1] ?? 0) - y * force * share;
			speed[source * 2] = (speed[source * 2] ?? 0) + x * force * (1 - share);
			speed[source * 2 + 1] = (speed[source * 2 + 1] ?? 0) + y * force * (1 - share);
		}
	};

	return {
		positions,
		tick() {
			if (count === 0 || (alpha < REST && !held)) return false;
			alpha = held ? Math.max(alpha * COOLING, 0.12) : alpha * COOLING;
			repel();
			pull();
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
