import { defaultRangeExtractor, useVirtualizer } from "@tanstack/react-virtual";
import { memo, type ReactNode, useCallback, useLayoutEffect, useRef, useState } from "react";

interface PickerRowsProps<T> {
	rows: readonly T[];
	/** Group-local index of the active option. It can be outside this group. */
	active: number;
	itemKey: (row: T) => string;
	render: (row: T, index: number) => ReactNode;
	estimate: number;
	initialHeight?: number;
}

/** A picker's scrollable listbox is positioned relative, so each group's offset includes preceding
 * groups and headings. Keep the active option mounted even on Home/End jumps: usePickerNav scrolls
 * that node into view and the search field names it by id. */
export function VirtualPickerRows<T>(props: PickerRowsProps<T>) {
	if (props.rows.length <= 40) return props.rows.map(props.render);
	return <WindowedRows {...props} />;
}

// A measurement or scroll only changes the visible range or positions. Keep the rows it retained.
function Row<T>({ row, index, render }: { row: T; index: number; render: PickerRowsProps<T>["render"] }) {
	return render(row, index);
}
const RetainedRow = memo(Row) as typeof Row;

function WindowedRows<T>(props: PickerRowsProps<T>) {
	const holder = useRef<HTMLDivElement>(null);
	const { rows, active, render, itemKey, estimate, initialHeight = 864 } = props;
	const [margin, setMargin] = useState(0);
	// biome-ignore lint/correctness/useExhaustiveDependencies: filtering and resizing can move preceding groups.
	useLayoutEffect(() => {
		const element = holder.current;
		const list = element?.closest('[role="listbox"]');
		if (!element || !list) return;
		const measure = () => setMargin(element.offsetTop);
		measure();
		if (typeof ResizeObserver === "undefined") return;
		const observer = new ResizeObserver(measure);
		observer.observe(list);
		for (const group of list.children) observer.observe(group);
		return () => observer.disconnect();
	}, [rows]);
	const virtual = useVirtualizer({
		count: rows.length,
		// Cover a picker (54 rem, 36 rem for the compact picker) before its viewport is measured.
		initialRect: { width: 0, height: initialHeight },
		getScrollElement: () => holder.current?.closest<HTMLDivElement>('[role="listbox"]') ?? null,
		estimateSize: () => estimate,
		getItemKey: useCallback((index: number) => itemKey(rows[index]), [rows, itemKey]),
		scrollMargin: margin,
		useFlushSync: false,
		overscan: 4,
		rangeExtractor: range => {
			const visible = defaultRangeExtractor(range);
			if (active >= 0 && active < rows.length && !visible.includes(active)) {
				if (active < range.startIndex) visible.unshift(active);
				else visible.push(active);
			}
			return visible;
		},
	});
	return (
		<div className="relative" ref={holder} style={{ height: virtual.getTotalSize() }}>
			{virtual.getVirtualItems().map(item => (
				<div
					className="absolute inset-x-0"
					data-index={item.index}
					key={item.key}
					ref={virtual.measureElement}
					style={{ top: item.start - margin }}
				>
					<RetainedRow row={rows[item.index]} index={item.index} render={render} />
				</div>
			))}
		</div>
	);
}
