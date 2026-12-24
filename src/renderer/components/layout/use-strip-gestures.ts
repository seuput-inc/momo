import { type MouseEvent, type PointerEvent, useEffect, useRef, useState } from "react";
import { isImeKeyEvent } from "../../lib/ime";
import { moveStripItems } from "../../lib/strip-move";
import { focusStripItem } from "../../lib/strip-tabs";
import { isPageTab, type StripItem } from "../../stores/page-tabs";
import { useTabsStore } from "../../stores/tabs";

const isGhost = (item: StripItem) => !isPageTab(item) && item.ghost === true;

interface Drag {
	pointer: number;
	start: number;
	ids: ReadonlySet<string>;
	drop?: { id: string; after: boolean };
}

function resetPicks() {
	if (useTabsStore.getState().stripSelection.size) useTabsStore.setState({ stripSelection: new Set() });
}

function tabButton(event: MouseEvent) {
	return (event.target as HTMLElement).closest<HTMLElement>("[data-session-tab]:not([disabled])");
}

export function useStripGestures(strip: readonly StripItem[], active: string | null) {
	const selection = useTabsStore(s => s.stripSelection);
	const order = strip.filter(tab => !isGhost(tab)).map(tab => tab.id);
	const picked = new Set(order.filter(id => selection.has(id)));
	const anchor = useRef<string | null>(null);
	const drag = useRef<Drag | null>(null);
	const suppressClick = useRef(false);
	const [drop, setDrop] = useState<Drag["drop"]>();
	function cancel() {
		drag.current = null;
		setDrop(undefined);
	}

	useEffect(() => {
		anchor.current = active;
		return resetPicks;
	}, [active]);

	useEffect(() => {
		function onEscape(event: KeyboardEvent) {
			if (event.key !== "Escape" || isImeKeyEvent(event) || event.defaultPrevented) return;
			if (!drag.current && !useTabsStore.getState().stripSelection.size) return;
			if (document.querySelector('[role="dialog"],[role="menu"]')) return;
			event.preventDefault();
			event.stopPropagation();
			anchor.current = active;
			resetPicks();
			drag.current = null;
			setDrop(undefined);
		}
		function outside(event: globalThis.PointerEvent) {
			if (!useTabsStore.getState().stripSelection.size) return;
			if ((event.target as HTMLElement).closest('[data-desktop-session-tabs],[role="menu"]')) return;
			anchor.current = active;
			resetPicks();
		}
		window.addEventListener("keydown", onEscape, true);
		document.addEventListener("pointerdown", outside, true);
		return () => {
			window.removeEventListener("keydown", onEscape, true);
			document.removeEventListener("pointerdown", outside, true);
		};
	}, [active]);

	function onTabClick(event: MouseEvent) {
		const id = tabButton(event)?.dataset.sessionTab;
		if (!id || (!suppressClick.current && !(event.shiftKey || event.metaKey || event.ctrlKey))) return;
		event.preventDefault();
		event.stopPropagation();
		if (suppressClick.current) {
			suppressClick.current = false;
			return;
		}
		const toggle = event.metaKey || event.ctrlKey;
		const next = new Set(picked);
		const from = order.indexOf(anchor.current && order.includes(anchor.current) ? anchor.current : (active ?? ""));
		const to = order.indexOf(id);
		if (event.shiftKey && from >= 0) {
			if (!toggle) next.clear();
			for (const key of order.slice(Math.min(from, to), Math.max(from, to) + 1)) next.add(key);
		} else {
			if (!next.size && active && order.includes(active)) next.add(active);
			if (!next.delete(id)) next.add(id);
			anchor.current = id;
		}
		// A single remaining tab becomes the normal active tab, so W and × still agree.
		if (next.size < 2) {
			const [only] = next;
			resetPicks();
			anchor.current = only ?? active;
			if (only && only !== active) void focusStripItem(only);
			return;
		}
		useTabsStore.setState({ stripSelection: next });
	}

	function onPointerDown(event: PointerEvent) {
		suppressClick.current = false;
		const button = tabButton(event);
		const id = button?.dataset.sessionTab;
		if (!button || !id || event.button !== 0 || event.pointerType === "touch" || strip.some(isGhost)) return;
		button.setPointerCapture?.(event.pointerId);
		drag.current = { pointer: event.pointerId, start: event.clientX, ids: picked.has(id) ? picked : new Set([id]) };
	}

	function onPointerMove(event: PointerEvent<HTMLDivElement>) {
		const current = drag.current;
		if (!current || current.pointer !== event.pointerId) return;
		const x = event.clientX;
		if (!current.drop && Math.abs(x - current.start) < 5) return;
		const list = event.currentTarget.querySelector<HTMLElement>('[role="tablist"]');
		if (!list) return;
		const bounds = list.getBoundingClientRect();
		if (x < bounds.left + 18) list.scrollLeft -= 12;
		else if (x > bounds.right - 18) list.scrollLeft += 12;
		// Measure the whole pill including the close control. The marker never changes its width.
		for (const button of list.querySelectorAll<HTMLElement>("[data-session-tab]")) {
			const id = button.dataset.sessionTab;
			if (!id) continue;
			const rect = (button.closest('[role="presentation"]') ?? button).getBoundingClientRect();
			const after = x >= rect.left + rect.width / 2;
			if (after && id !== order.at(-1)) continue;
			suppressClick.current = true;
			if (current.drop?.id !== id || current.drop.after !== after) {
				current.drop = { id, after };
				setDrop(current.drop);
			}
			break;
		}
	}

	function onPointerUp(event: PointerEvent) {
		const current = drag.current;
		if (!current || current.pointer !== event.pointerId) return;
		cancel();
		const target = current.drop;
		if (!target) return;
		if (useTabsStore.getState().tabs.some(tab => tab.ghost)) return;
		void moveStripItems(current.ids, target.id, target.after);
	}

	return {
		picked,
		drop,
		clearSelection: () => {
			anchor.current = active;
			resetPicks();
		},
		onTabClick,
		handlers: {
			onPointerDown,
			onPointerMove,
			onPointerUp,
			onPointerCancel: cancel,
			onLostPointerCapture: cancel,
		},
	};
}
