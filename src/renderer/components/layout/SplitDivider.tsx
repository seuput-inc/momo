/**
 * A split's divider: dragging and keys on it, within the ratios that leave each pane its 320 px. A split is shown only
 * where the list docks (a drawer layout shows one pane, `useSinglePane`), and every such layout has the session list's
 * chunk before its first frame (sidebar-chunk.ts), so the divider rides in that chunk (Sidebar.tsx re-exports it) and
 * never on a phone's first screen. SplitWorkspace holds the divider's 5 px track with a plain bar until it is here.
 */
import { Columns2, Rows2 } from "lucide-react";
import type { RefObject } from "react";
import { useRef } from "react";
import type { SplitLayout, SplitNode } from "../../../shared/split-layout";
import { cx } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { useTabsStore } from "../../stores/tabs";
import { DIVIDER_SIZE, laidOut, SESSION_MIN_WIDTH, splitGrid } from "./session-room";

const RATIO_STEP = 0.05;

/** The ratios a split may be dragged or keyed to (`updateSplitRatio`'s own range). */
export const RATIO_RANGE = [0.2, 0.8] as const;

/** The narrowest a split can be drawn at its own ratios with every pane at `SESSION_MIN_WIDTH`. */
export function splitMinWidth(node: SplitNode): number {
	if ("tabId" in node) return SESSION_MIN_WIDTH;
	const first = splitMinWidth(node.first);
	const second = splitMinWidth(node.second);
	if (node.axis === "rows") return Math.max(first, second);
	return DIVIDER_SIZE + Math.max(first / node.ratio, second / (1 - node.ratio));
}

/**
 * The ratios a split drawn `width` wide may take while each of its panes keeps `SESSION_MIN_WIDTH` (a drag, the
 * divider's keys and its `aria-valuemin`/`max` alike), inside `RATIO_RANGE`; null where no ratio leaves both sides
 * their room. A stacked split's ratio sets heights, which have no such minimum.
 */
export function ratioLimits(node: SplitLayout, width: number): readonly [number, number] | null {
	if (node.axis === "rows") return RATIO_RANGE;
	const shared = width - DIVIDER_SIZE;
	const low = Math.max(RATIO_RANGE[0], laidOut(splitMinWidth(node.first)) / shared);
	const high = Math.min(RATIO_RANGE[1], 1 - laidOut(splitMinWidth(node.second)) / shared);
	return low <= high ? [low, high] : null;
}

const clampRatio = (ratio: number, [low, high]: readonly [number, number]) => Math.min(high, Math.max(low, ratio));

export function SplitDivider({
	node,
	path,
	width,
	grid,
}: {
	node: SplitLayout;
	path: ("first" | "second")[];
	/** The width the split is drawn at (SplitWorkspace `SplitBranch`). */
	width: number;
	/** The split's grid, restyled while a drag is under way. */
	grid: RefObject<HTMLDivElement | null>;
}) {
	const t = useT();
	const setRatio = useTabsStore(state => state.setSplitRatio);
	const dragging = useRef(false);
	const pending = useRef<number | null>(null);
	const columns = node.axis === "columns";
	// Each pane keeps its 320 px while the person drags or keys.
	const limits = ratioLimits(node, width);
	const finish = () => {
		if (!dragging.current) return;
		dragging.current = false;
		setRatio(pending.current ?? node.ratio, path);
		pending.current = null;
	};
	return (
		<div
			role="separator"
			tabIndex={0}
			aria-label={t("split.resize")}
			aria-orientation={columns ? "vertical" : "horizontal"}
			aria-valuemin={Math.round((limits?.[0] ?? node.ratio) * 100)}
			aria-valuemax={Math.round((limits?.[1] ?? node.ratio) * 100)}
			aria-valuenow={Math.round(node.ratio * 100)}
			onKeyDown={event => {
				const decrease = columns ? event.key === "ArrowLeft" : event.key === "ArrowUp";
				const increase = columns ? event.key === "ArrowRight" : event.key === "ArrowDown";
				if (!decrease && !increase) return;
				event.preventDefault();
				// A key never takes a pane under its 320 px: the last step stops at the limit, and none moves where no
				// ratio leaves both their room.
				if (!limits) return;
				const next = clampRatio(node.ratio + (increase ? RATIO_STEP : -RATIO_STEP), limits);
				if (next !== node.ratio) setRatio(next, path);
			}}
			onPointerDown={event => {
				dragging.current = true;
				pending.current = node.ratio;
				event.currentTarget.setPointerCapture(event.pointerId);
			}}
			onPointerMove={event => {
				const element = grid.current;
				if (!dragging.current || !element || !limits) return;
				const bounds = element.getBoundingClientRect();
				const raw = columns
					? (event.clientX - bounds.left) / bounds.width
					: (event.clientY - bounds.top) / bounds.height;
				pending.current = clampRatio(raw, limits);
				Object.assign(element.style, splitGrid(node.axis, pending.current));
			}}
			onPointerUp={event => {
				finish();
				event.currentTarget.releasePointerCapture(event.pointerId);
			}}
			onPointerCancel={finish}
			className={cx(
				"omp-split-divider group relative z-(--sc-z-raised) touch-none bg-(--sc-line) focus-visible:bg-(--sc-accent)",
				columns ? "cursor-col-resize" : "cursor-row-resize",
			)}
		>
			<span className="pointer-events-none absolute inset-0 m-auto flex size-5 items-center justify-center rounded-full bg-(--sc-surface-popover) text-(--sc-text-muted) opacity-0 shadow-(--sc-shadow-sm) transition-opacity duration-(--sc-duration-fast) ease-(--sc-ease-standard) group-hover:opacity-100 group-focus-visible:opacity-100">
				{columns ? (
					<Columns2 className="size-(--sc-icon-sm)" aria-hidden />
				) : (
					<Rows2 className="size-(--sc-icon-sm)" aria-hidden />
				)}
			</span>
		</div>
	);
}
