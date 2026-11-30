/**
 * A treemap's rectangles, in percent of its box (Orca's `workspace-space-layout.ts`, stablyai/orca
 * `components/status-bar/workspace-storage/overview/` at d75eb51c, MIT; adapted): the entries, largest first, split
 * into two halves of about equal size along the box's longer side, again and again. Entries of no size are left out.
 */
export interface TreemapInput {
	id: string;
	label: string;
	sizeBytes: number;
}

export interface TreemapRect extends TreemapInput {
	x: number;
	y: number;
	width: number;
	height: number;
	/** Its place among the drawn rectangles (picks its fill). */
	index: number;
}

interface Bounds {
	x: number;
	y: number;
	width: number;
	height: number;
}

const sumSizes = (items: readonly TreemapInput[]): number =>
	items.reduce((sum, item) => sum + Math.max(0, item.sizeBytes), 0);

/** The cut that leaves the two sides' sizes closest to half each (each side keeps at least one entry). */
function splitBalanced(items: readonly TreemapInput[]): [TreemapInput[], TreemapInput[]] {
	const total = sumSizes(items);
	if (items.length <= 1 || total <= 0) return [[...items], []];
	const target = total / 2;
	let running = 0;
	let split = 0;
	for (let index = 0; index < items.length; index++) {
		const next = running + Math.max(0, items[index].sizeBytes);
		if (index > 0 && Math.abs(target - running) < Math.abs(target - next)) break;
		running = next;
		split = index + 1;
	}
	split = Math.min(items.length - 1, Math.max(1, split));
	return [items.slice(0, split), items.slice(split)];
}

function layout(items: readonly TreemapInput[], bounds: Bounds, output: TreemapRect[]): void {
	if (items.length === 0 || bounds.width <= 0 || bounds.height <= 0) return;
	if (items.length === 1) {
		output.push({ ...items[0], ...bounds, index: output.length });
		return;
	}
	const total = sumSizes(items);
	if (total <= 0) return;
	const [first, second] = splitBalanced(items);
	const ratio = sumSizes(first) / total;
	if (bounds.width >= bounds.height) {
		const width = bounds.width * ratio;
		layout(first, { ...bounds, width }, output);
		layout(second, { ...bounds, x: bounds.x + width, width: bounds.width - width }, output);
		return;
	}
	const height = bounds.height * ratio;
	layout(first, { ...bounds, height }, output);
	layout(second, { ...bounds, y: bounds.y + height, height: bounds.height - height }, output);
}

/** The rectangles of `items` in a 100 × `aspect·100` box (`aspect` = height ÷ width), largest first. */
export function buildTreemap(items: readonly TreemapInput[], aspect = 1): TreemapRect[] {
	const sorted = items
		.filter(item => item.sizeBytes > 0)
		.sort((a, b) => b.sizeBytes - a.sizeBytes || a.label.localeCompare(b.label));
	const output: TreemapRect[] = [];
	layout(sorted, { x: 0, y: 0, width: 100, height: 100 * aspect }, output);
	return output;
}
