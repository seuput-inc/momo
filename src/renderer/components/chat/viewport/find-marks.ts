/**
 * The Find bars' marks. The CSS highlights (`::highlight(omp-find)`, `omp-find-active`) are the document's, one of
 * each, while a split window can hold a Find bar per pane: each bar keeps its own matches here, and the highlights
 * paint them all, so one bar's search never wipes another's.
 */
const bars = new Map<string, { all: readonly Range[]; active: Range | null }>();

/** The page's highlight registry; absent where the CSS Custom Highlight API is (an older WebKit): nothing is painted. */
function highlightRegistry(): HighlightRegistry | null {
	return typeof Highlight === "undefined" || typeof CSS === "undefined" || !("highlights" in CSS)
		? null
		: CSS.highlights;
}

function paint(name: string, ranges: readonly Range[]): void {
	const registry = highlightRegistry();
	if (!registry) return;
	if (ranges.length === 0) registry.delete(name);
	else registry.set(name, new Highlight(...ranges));
}

function paintAll(): void {
	const all: Range[] = [];
	const active: Range[] = [];
	for (const marks of bars.values()) {
		all.push(...marks.all);
		if (marks.active) active.push(marks.active);
	}
	paint("omp-find", all);
	paint("omp-find-active", active);
}

export function setBarMarks(bar: string, all: readonly Range[], active: Range | null): void {
	bars.set(bar, { all, active });
	paintAll();
}

export function clearBarMarks(bar: string): void {
	if (bars.delete(bar)) paintAll();
}
