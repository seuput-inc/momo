/** Where the reader is: the heading on screen, the way between the text and its picture, and how the document is laid out. */
import { create } from "zustand";
import { headingElements, type OutlineItem } from "./outline";

const KEY = "omp.home.layout";

interface Layout {
	/** The editor shows the text beside its preview. */
	split: boolean;
	/** The small graph of the document's neighbours is open. */
	graph: boolean;
}

function storedLayout(): Layout {
	try {
		const saved = JSON.parse(localStorage.getItem(KEY) ?? "null") as Partial<Record<keyof Layout, unknown>> | null;
		return { split: saved?.split === true, graph: saved?.graph !== false };
	} catch {
		return { split: false, graph: true };
	}
}

interface ReadingPlace extends Layout {
	/** The outline item being read; -1 above the first heading. */
	active: number;
	setActive: (active: number) => void;
	setLayout: (layout: Partial<Layout>) => void;
}

export const useReadingPlace = create<ReadingPlace>()((set, get) => ({
	...storedLayout(),
	active: -1,
	setActive: active => {
		if (get().active !== active) set({ active });
	},
	setLayout: layout => {
		set(layout);
		const { split, graph } = get();
		try {
			localStorage.setItem(KEY, JSON.stringify({ split, graph }));
		} catch {
			// Best effort: the layout stays for this window.
		}
	},
}));

/** `value` carried from one rising scale to another, straight between the marks they share. */
export function carried(value: number, from: readonly number[], to: readonly number[]): number {
	let at = 0;
	while (at + 2 < from.length && value >= (from[at + 1] ?? 0)) at++;
	const [low = 0, high = 0] = [from[at], from[at + 1]];
	const [start = 0, end = 0] = [to[at], to[at + 1]];
	if (high <= low) return start;
	return start + (end - start) * Math.min(1, Math.max(0, (value - low) / (high - low)));
}

/** The last outline item that begins at or before `offset`. */
export const headingAt = (outline: readonly OutlineItem[], offset: number): number =>
	outline.findLastIndex(item => item.offset <= offset);

/** The headings of a drawn document and where each one is, as marks both its text and its picture share. */
export interface DrawnPlaces {
	offsets: number[];
	tops: number[];
	/** Outline item of each inner mark. */
	items: number[];
}

export function drawnPlaces(root: HTMLElement, outline: readonly OutlineItem[], length: number): DrawnPlaces {
	const base = root.getBoundingClientRect().top - root.scrollTop;
	const places: DrawnPlaces = { offsets: [0], tops: [0], items: [] };
	headingElements(root, outline).forEach((element, item) => {
		const top = element ? element.getBoundingClientRect().top - base : 0;
		const offset = outline[item]?.offset ?? 0;
		if (!element || top < (places.tops.at(-1) ?? 0)) return;
		places.offsets.push(offset);
		places.tops.push(top);
		places.items.push(item);
	});
	places.offsets.push(Math.max(length, places.offsets.at(-1) ?? 0));
	places.tops.push(Math.max(root.scrollHeight, places.tops.at(-1) ?? 0));
	return places;
}
