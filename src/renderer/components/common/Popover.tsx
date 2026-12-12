/**
 * Popover — a small, non-modal panel anchored to the control that opened it.
 *
 * Container policy (components/common/README.md): use a Popover for quick, contextual
 * controls that keep the page visible — run settings next to the composer,
 * session status from the title bar, a filter, a colour or emoji choice.
 * Content must fit without scrolling a long way; anything bigger is a Sheet
 * or a page. Focus moves into the popover on open; Escape, an outside press
 * or `onClose` dismisses it and focus returns to the anchor. For a plain
 * list of actions use MenuButton instead.
 */

import {
	type CSSProperties,
	type ReactNode,
	type RefObject,
	useEffect,
	useLayoutEffect,
	useRef,
	useState,
} from "react";
import { useBackLayer } from "../../hooks/use-back-layer";
import { useOverlayPresence } from "../../hooks/use-overlay-presence";
import { useShellInput, useShellMode } from "../../hooks/use-shell-mode";
import { cx } from "../../lib/format";
import { isImeKeyEvent } from "../../lib/ime";
import { isTopmostDialog, registerDialogLayer } from "./dialog-layer";
import { OverlayPortal } from "./OverlayPortal";
import { POPOVER_FOCUSABLE, tabOutOfPopover } from "./popover-focus";
import { SheetHandle } from "./Sheet";
import { useModalLayer } from "./use-modal-layer";

export type PopoverPlacement = "bottom-start" | "bottom-end" | "top-start" | "top-end";

const GAP = 6;
const MARGIN = 8;

/**
 * The room on the side the popover prefers, as `--sc-popover-room` on its layer, so a tall panel (the Run settings)
 * can cap itself to it (`max-h-[min(40rem,var(--sc-popover-room))]`) and scroll instead of flipping or covering the
 * window's top bars: above its anchor the room ends under the lowest `.omp-topbar` that sits above it.
 */
function preferredRoom(anchor: DOMRect, placement: PopoverPlacement): number {
	if (placement.startsWith("bottom")) return window.innerHeight - anchor.bottom - GAP - MARGIN;
	let ceiling = 0;
	for (const bar of document.querySelectorAll<HTMLElement>(".omp-topbar")) {
		const { bottom } = bar.getBoundingClientRect();
		if (bottom <= anchor.top) ceiling = Math.max(ceiling, bottom);
	}
	return anchor.top - GAP - ceiling - MARGIN;
}

/** Popover panel visuals: the floating glass (`.omp-floating`, global.css). */
export function PopoverSurface({ className, children }: { className?: string; children: ReactNode }) {
	return (
		<div
			className={cx(
				"omp-floating max-w-[min(22.5rem,calc(100vw-1rem))] max-h-[calc(100dvh-1rem)] overflow-y-auto rounded-(--sc-radius-lg) border border-(--sc-line) p-3 text-(--sc-text)",
				className,
			)}
		>
			{children}
		</div>
	);
}

export interface PopoverProps {
	open: boolean;
	onClose: () => void;
	/** The trigger; the popover lines up with its edge and returns focus to it. */
	anchorRef: RefObject<HTMLElement | null>;
	placement?: PopoverPlacement;
	/** Accessible name of the panel. */
	ariaLabel: string;
	className?: string;
	children: ReactNode;
}

export function Popover({
	open,
	onClose,
	anchorRef,
	placement = "bottom-start",
	ariaLabel,
	className,
	children,
}: PopoverProps) {
	const panelRef = useRef<HTMLDivElement>(null);
	const onCloseRef = useRef(onClose);
	onCloseRef.current = onClose;
	const [position, setPosition] = useState<{ left: number; top: number; room: number; origin: string } | null>(null);
	const sheet = useShellMode() === "phone";
	// The panel stays mounted for its exit (a sheet's is longer than a popover's); the effects below follow `open`,
	// so the layer, focus and listeners are gone the moment it closes while the panel finishes leaving.
	const { mounted, closing } = useOverlayPresence(open, sheet ? "med" : "instant");
	const touch = useShellInput() === "touch";
	// The system back gesture dismisses it on any touch screen, as it does a touch ContextMenu: on a tablet (where it
	// stays a popover) back otherwise left the page, or closed the installed app.
	useModalLayer(open && sheet, panelRef, onClose);
	useBackLayer(open && !sheet && touch, onClose);

	useLayoutEffect(() => {
		if (sheet) {
			setPosition(null);
			return;
		}
		if (!open) return;
		const place = () => {
			const anchor = anchorRef.current?.getBoundingClientRect();
			const panel = panelRef.current;
			if (!anchor || !panel) return;
			// The layout box, not the bounding box: the pop-in animation starts
			// scaled down, and a scaled measure lets the grown panel overrun the edge.
			const { offsetWidth: width = 0, offsetHeight: height = 0 } = panel;
			let left = placement.endsWith("end") ? anchor.right - width : anchor.left;
			let top = placement.startsWith("top") ? anchor.top - height - GAP : anchor.bottom + GAP;
			// Flip vertically when the preferred side has no room.
			if (top + height > window.innerHeight - MARGIN) top = anchor.top - height - GAP;
			if (top < MARGIN) top = anchor.bottom + GAP;
			left = Math.min(Math.max(MARGIN, left), window.innerWidth - width - MARGIN);
			top = Math.min(Math.max(MARGIN, top), window.innerHeight - height - MARGIN);
			// Grows from the trigger's side: its center on the edge facing the panel.
			const origin = `${Math.min(Math.max(anchor.left + anchor.width / 2 - left, 0), width)}px ${top >= anchor.bottom ? "0" : "100%"}`;
			setPosition({ left, top, room: Math.max(0, preferredRoom(anchor, placement)), origin });
		};
		place();
		window.addEventListener("resize", place);
		// Content that grows or shrinks while open (an expanding section) re-places
		// the panel, so it never spills past the window edge or over its trigger.
		const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(place);
		if (panelRef.current) observer?.observe(panelRef.current);
		return () => {
			window.removeEventListener("resize", place);
			observer?.disconnect();
		};
	}, [open, placement, anchorRef, sheet]);

	useEffect(() => {
		if (!open) return;
		const onDown = (event: PointerEvent) => {
			const panel = panelRef.current;
			if (!isTopmostDialog(panel)) return;
			const target = event.target as globalThis.Node | null;
			if (panel?.contains(target) || anchorRef.current?.contains(target)) return;
			// A menu opened from inside the panel renders in a portal: pressing its items is not an outside press.
			if (target instanceof Element && target.closest('[role="menu"]')) return;
			onCloseRef.current();
		};
		document.addEventListener("pointerdown", onDown);
		return () => document.removeEventListener("pointerdown", onDown);
	}, [open, anchorRef]);

	useEffect(() => {
		if (!open || sheet) return;
		const panel = panelRef.current;
		const unregisterLayer = registerDialogLayer(panel);
		(panel?.querySelector<HTMLElement>(POPOVER_FOCUSABLE) ?? panel)?.focus();
		const onKey = (event: KeyboardEvent) => {
			if (isImeKeyEvent(event) || !isTopmostDialog(panel)) return;
			if (event.key === "Tab") {
				if (panel && tabOutOfPopover(event, panel, anchorRef.current)) onCloseRef.current();
				return;
			}
			if (event.key !== "Escape") return;
			event.preventDefault();
			event.stopImmediatePropagation();
			onCloseRef.current();
		};
		document.addEventListener("keydown", onKey, true);
		return () => {
			document.removeEventListener("keydown", onKey, true);
			const hadFocus = panel?.contains(document.activeElement) ?? false;
			unregisterLayer();
			if (hadFocus || document.activeElement === document.body) anchorRef.current?.focus();
		};
	}, [open, anchorRef, sheet]);

	if (!mounted) return null;
	// On a phone the popover is a bottom sheet: a panel anchored to a thumb-sized trigger has no room beside it.
	if (sheet) {
		return (
			<OverlayPortal
				className={cx("omp-action-sheet-overlay", closing ? "omp-fade-out" : "omp-fade-in")}
				data-action-sheet=""
				inert={closing}
				role="presentation"
			>
				<div
					aria-label={ariaLabel}
					aria-modal={!closing}
					className={cx("omp-action-sheet outline-none", closing ? "omp-sheet-out" : "omp-sheet-in-bottom")}
					ref={panelRef}
					role={closing ? "presentation" : "dialog"}
					tabIndex={-1}
				>
					<SheetHandle onClose={onClose} panelRef={panelRef} />
					<PopoverSurface className={cx("omp-action-sheet-surface", className)}>{children}</PopoverSurface>
				</div>
			</OverlayPortal>
		);
	}
	return (
		<OverlayPortal
			aria-label={ariaLabel}
			aria-modal={false}
			className={cx(closing ? "omp-pop-out" : "omp-pop-in", "fixed z-(--sc-z-popover) outline-none")}
			inert={closing}
			ref={panelRef}
			role={closing ? "presentation" : "dialog"}
			// Unpositioned first frame: transparent rather than hidden, so focus can land inside.
			style={
				position
					? ({
							left: position.left,
							top: position.top,
							"--sc-popover-room": `${position.room}px`,
							"--sc-pop-origin": position.origin,
						} as CSSProperties)
					: { left: 0, top: 0, opacity: 0 }
			}
			tabIndex={-1}
		>
			<PopoverSurface className={className}>{children}</PopoverSurface>
		</OverlayPortal>
	);
}
