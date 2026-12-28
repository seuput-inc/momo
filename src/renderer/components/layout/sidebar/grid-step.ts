/**
 * The arrow keys among rows that stand two on a line (`data-roving-grid`, a bot group's members): ←/→ go to the row
 * beside, ↑/↓ to the line above or below as drawn, the nearest row of a line that is not full. Past the first or last
 * line ↑/↓ leave the grid for the list's next item, and stay when there is none. In one column they step as in any
 * other list. Undefined where the list's own keys apply: outside a grid, another key, ←/→ with nothing beside.
 */
export function gridStep(items: readonly HTMLElement[], from: Element | null, key: string): HTMLElement | undefined {
	const across = key === "ArrowLeft" || key === "ArrowRight";
	if (!across && key !== "ArrowUp" && key !== "ArrowDown") return undefined;
	const current = items.find(item => item === from);
	const grid = current?.closest("[data-roving-grid]");
	if (!current || !grid) return undefined;
	const cells = items.filter(item => grid.contains(item));
	// Its row, not the name's button in it: names of one line are not all as wide.
	const at = (item: HTMLElement) => (item.closest(".omp-list-row") ?? item).getBoundingClientRect();
	const here = at(current);
	const forward = key === "ArrowRight" || key === "ArrowDown";
	if (across) {
		const beside = cells[cells.indexOf(current) + (forward ? 1 : -1)];
		return beside && Math.abs(at(beside).top - here.top) < 1 ? beside : undefined;
	}
	const beyond = cells.filter(item => (forward ? at(item).top - here.top : here.top - at(item).top) >= 1);
	if (beyond.length === 0) {
		const edge = forward ? cells.at(-1) : cells[0];
		return edge && (items[items.indexOf(edge) + (forward ? 1 : -1)] ?? current);
	}
	const distance = (item: HTMLElement) =>
		Math.abs(at(item).top - here.top) * 1e4 + Math.abs(at(item).left - here.left);
	return beyond.reduce((best, item) => (distance(item) < distance(best) ? item : best));
}
