import {
	closestCenter,
	type DndContextProps,
	type DragEndEvent,
	PointerSensor,
	useSensor,
	useSensors,
} from "@dnd-kit/core";
import { useRef } from "react";
import { reorderKeys } from "../../bots/bot-view";
import { useSidebarListMotion } from "./use-sidebar-list-motion";

/**
 * A sidebar lane whose rows (`keys`, top first) the person puts in order: a drag armed after a short move, so a click
 * still opens the row, or a step up or down from its menu and keys. `onOrder` gets the whole new order.
 */
export function useLaneSort(keys: readonly string[], filtering: boolean, onOrder: (next: string[]) => void) {
	const laneRef = useRef<HTMLDivElement>(null);
	const dropped = useSidebarListMotion(laneRef, keys, filtering);
	const sensors = useSensors(useSensor(PointerSensor, { activationConstraint: { distance: 6 } }));
	// The click a drop ends with lands on the row it moved: it must not open that row.
	const dragging = useRef(false);
	const settle = () => setTimeout(() => (dragging.current = false), 0);
	const reorder = (active: string, over: string | undefined): boolean => {
		const next = over === undefined ? null : reorderKeys(keys, active, over);
		if (next) onOrder(next);
		return next !== null;
	};
	const context: DndContextProps = {
		collisionDetection: closestCenter,
		onDragCancel: settle,
		onDragEnd: ({ active, over }: DragEndEvent) => {
			settle();
			// dnd-kit's own transform already eased the dragged row into place: that commit plays no glide.
			if (over && reorder(String(active.id), String(over.id))) dropped();
		},
		onDragStart: () => (dragging.current = true),
		sensors,
	};
	return {
		laneRef,
		dragging,
		context,
		/** Moves `key` one place; false at an end. */
		move: (key: string, delta: -1 | 1) => reorder(key, keys[keys.indexOf(key) + delta]),
	};
}
