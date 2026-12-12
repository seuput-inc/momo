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
	/** A short list inside a phone sheet floats above the field when the whole list fits. */
	phoneDropdown?: boolean;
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
	phoneDropdown = false,
	ariaLabel,
	className,
	children,
}: PopoverProps) {
	const panelRef = useRef<HTMLDivElement>(null);
	const onCloseRef = useRef(onClose);
	onCloseRef.current = onClose;
	const [position, setPosition] = useState<{ left: number; top: number; room: number; origin: string } | null>(null);
	const phone = useShellMode() === "phone";
	const [fallback, setFallback] = useState(false);
	const dropdown = phone && phoneDropdown && !fallback;
	const sheet = phone && !dropdown;
	// The panel stays mounted for its exit (a sheet's is longer than a popover's); the effects below follow `open`,
	// so the layer, focus and listeners are gone the moment it closes while the panel finishes leaving.
	const { mounted, closing } = useOverlayPresence(open, sheet ? "med" : "instant");
	const touch = useShellInput() === "touch";
	// The system back gesture dismisses it on any touch screen, as it does a touch ContextMenu: on a tablet (where it
	// stays a popover) back otherwise left the page, or closed the installed app.
	useModalLayer(open && phone, panelRef, onClose);
	useBackLayer(open && !phone && touch, onClose);

	useLayoutEffect(() => {
		if (!open) {
			if (!mounted) setFallback(false);
			return;
		}
		if (sheet) {
			setPosition(null);
			return;
		}
		const viewport = window.visualViewport;
		const place = () => {
			const anchor = anchorRef.current?.getBoundingClientRect();
			const panel = panelRef.current;
			if (!anchor || !panel) return;
			// The layout box, not the bounding box: the pop-in animation starts
			// scaled down, and a scaled measure lets the grown panel overrun the edge.
			const { offsetWidth: width = 0, offsetHeight: height = 0 } = panel;
			if (dropdown) {
				const x = viewport?.offsetLeft ?? 0;
				const y = viewport?.offsetTop ?? 0;
				const right = x + (viewport?.width ?? window.innerWidth) - MARGIN;
				const bottom = y + (viewport?.height ?? window.innerHeight) - MARGIN;
				const top = anchor.top - GAP - height;
				// Keep the fallback for this opening: its full-width layout is not a floating panel measurement.
				if (
					top < y + MARGIN ||
					anchor.top - GAP > bottom ||
					width > right - x - MARGIN ||
					(panel.firstElementChild && panel.firstElementChild.scrollHeight > panel.firstElementChild.clientHeight)
				) {
					setFallback(true);
					return;
				}
				const left = Math.max(x + MARGIN, Math.min(anchor.right - width, right - width));
				setPosition({ left, top, room: anchor.top - GAP - y - MARGIN, origin: "bottom right" });
				return;
			}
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
		if (dropdown) {
			viewport?.addEventListener("resize", place);
			viewport?.addEventListener("scroll", place);
			document.addEventListener("scroll", place, true);
		}
		// Content that grows or shrinks while open (an expanding section) re-places
		// the panel, so it never spills past the window edge or over its trigger.
		const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(place);
		if (panelRef.current) observer?.observe(panelRef.current);
		return () => {
			window.removeEventListener("resize", place);
			viewport?.removeEventListener("resize", place);
			viewport?.removeEventListener("scroll", place);
			document.removeEventListener("scroll", place, true);
			observer?.disconnect();
		};
	}, [open, mounted, placement, anchorRef, sheet, dropdown]);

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
		if (!open || phone) return;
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
	}, [open, anchorRef, phone]);

	if (!mounted) return null;
	// Unpositioned first frame: transparent so keyboard focus can land inside.
	const floatingStyle = position
		? ({
				left: position.left,
				top: position.top,
				"--sc-popover-room": `${position.room}px`,
				"--sc-pop-origin": position.origin,
			} as CSSProperties)
		: { left: 0, top: 0, opacity: 0 };
	// One phone layer even when the viewport shrinks and the dropdown needs the full sheet.
	if (phone) {
		return (
			<OverlayPortal
				className={
					sheet
						? cx("omp-action-sheet-overlay", closing ? "omp-fade-out" : "omp-fade-in")
						: "no-drag fixed inset-0 z-(--sc-z-popover)"
				}
				data-action-sheet={sheet ? "" : undefined}
				inert={closing}
				role="presentation"
			>
				<div
					aria-label={ariaLabel}
					aria-modal={!closing}
					className={cx(
						"outline-none",
						sheet
							? cx("omp-action-sheet", closing ? "omp-sheet-out" : "omp-sheet-in-bottom")
							: cx("fixed", closing ? "omp-pop-out" : "omp-pop-in"),
					)}
					data-phone-dropdown={dropdown ? "" : undefined}
					style={dropdown ? floatingStyle : undefined}
					ref={panelRef}
					role={closing ? "presentation" : "dialog"}
					tabIndex={-1}
				>
					{sheet && <SheetHandle onClose={onClose} panelRef={panelRef} />}
					<PopoverSurface
						className={cx(sheet ? "omp-action-sheet-surface" : "[--sc-floating-mix:100%]", className)}
					>
						{children}
					</PopoverSurface>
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
			style={floatingStyle}
			tabIndex={-1}
		>
			<PopoverSurface className={className}>{children}</PopoverSurface>
		</OverlayPortal>
	);
}
