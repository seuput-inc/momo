/** How this device shows the graph: the layout, its forces and what is drawn. */
import { useState } from "react";
import type { GraphForces, GraphLayoutMode } from "./graph-layout";

export interface GraphSettings extends GraphForces {
	layout: GraphLayoutMode;
	/** How many names are drawn: 1 is as many as read well. */
	labels: number;
	/** Arrows on every link; a replacement has one either way. */
	arrows: boolean;
	orphans: boolean;
	missing: boolean;
	/** Null until the person chooses: a large graph has it. */
	minimap: boolean | null;
}

export const GRAPH_DEFAULTS: GraphSettings = {
	layout: "force",
	repulsion: 1,
	distance: 1,
	labels: 1,
	arrows: false,
	orphans: true,
	missing: true,
	minimap: null,
};
export const FORCE_RANGE = { min: 0.4, max: 2, step: 0.1 } as const;
export const LABEL_RANGE = { min: 0, max: 2, step: 0.25 } as const;
/** Pages from which the graph has its minimap by itself; a phone has no room for it. */
const MAPPED = 200;
export const showsMinimap = ({ minimap }: GraphSettings, pages: number, phone: boolean): boolean =>
	minimap ?? (!phone && pages > MAPPED);
const KEY = "omp.home.graph";

export function readSettings(saved: unknown): GraphSettings {
	const from = (saved && typeof saved === "object" ? saved : {}) as Partial<Record<keyof GraphSettings, unknown>>;
	const number = (value: unknown, { min, max }: { min: number; max: number }) =>
		typeof value === "number" && Number.isFinite(value) ? Math.min(max, Math.max(min, value)) : 1;
	return {
		layout: from.layout === "radial" || from.layout === "cluster" ? from.layout : "force",
		repulsion: number(from.repulsion, FORCE_RANGE),
		distance: number(from.distance, FORCE_RANGE),
		labels: number(from.labels, LABEL_RANGE),
		arrows: from.arrows === true,
		orphans: from.orphans !== false,
		missing: from.missing !== false,
		minimap: typeof from.minimap === "boolean" ? from.minimap : null,
	};
}

export function useGraphSettings(): [GraphSettings, (change: Partial<GraphSettings>) => void] {
	const [settings, setSettings] = useState(() => {
		try {
			return readSettings(JSON.parse(localStorage.getItem(KEY) ?? "null"));
		} catch {
			return GRAPH_DEFAULTS;
		}
	});
	return [
		settings,
		change => {
			const next = { ...settings, ...change };
			setSettings(next);
			try {
				localStorage.setItem(KEY, JSON.stringify(next));
			} catch {
				// Best effort: the choice stays for this window.
			}
		},
	];
}
