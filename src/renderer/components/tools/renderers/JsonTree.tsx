import { Suspense } from "react";
import { lazyChunk } from "../../../lib/chunk-load";
import { Skeleton } from "../../common";

/**
 * Bounded JSON tree for tool output, after stock pi-coding-agent `ui/styles/tools/json-tree.ts`
 * (`jsonTreeRows`): the expanded policy — depth 6, 200 rows, scalars
 * up to 2000 characters — with the collapsed depth (2) open at first. Root
 * keys `i` and `__partialJson` stay hidden like stock's `ui/tools/args.ts` `HIDDEN_KEYS`.
 * A card body is already "expanded" in the GUI, so the deeper levels are one
 * keyboard/click step away instead of behind a whole-card toggle.
 */
export const JSON_TREE_MAX_DEPTH = 6;
export const JSON_TREE_MAX_ROWS = 200;
export const JSON_TREE_SCALAR_CHARS = 2000;
/** Stock's collapsed depth: the levels open before the reader expands further. */
export const JSON_TREE_OPEN_DEPTH = 2;

/** Parse tool text as JSON only when it looks like an object or array, as stock does. */
export function parseJsonOutput(text: string): { ok: true; value: unknown } | { ok: false } {
	const trimmed = text.trim();
	if (!trimmed.startsWith("{") && !trimmed.startsWith("[")) return { ok: false };
	try {
		return { ok: true, value: JSON.parse(trimmed) };
	} catch {
		return { ok: false };
	}
}

export interface JsonTreeProps {
	value: unknown;
	/** Hide the root `i` / `__partialJson` keys (tool arguments). */
	hideRootKeys?: boolean;
	/** Accessible name of the tree. */
	label: string;
	/** Levels open at first; stock opens submitted yield data to the depth cap. */
	openDepth?: number;
}

// Its own chunk with the shared TreeView: the paired phone's first screen stays inside its JavaScript budget
// (scripts/check-main-bundle.ts). A tool card's JSON shows a moment after the card on its first use.
const LazyJsonTreeView = lazyChunk(() => import("./JsonTreeView").then(module => ({ default: module.JsonTreeView })));

export function JsonTree(props: JsonTreeProps) {
	return (
		<Suspense fallback={<Skeleton className="h-12 w-full" />}>
			<LazyJsonTreeView {...props} />
		</Suspense>
	);
}
