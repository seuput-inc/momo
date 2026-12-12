/**
 * SelectionActions — a few actions beside text the person selected inside a surface (Orca's
 * `selection-quotes/SelectionAddToChatPopover.tsx`, MIT): "Add to chat" in a transcript or a file, "Add note" in a
 * document.
 *
 * Rules (Orca's): offered only once the selection settles (a mouse release, a key release; with no mouse button down,
 * as a finger's long press selects, once the selection has kept still for `QUIET_SETTLE_MS`); after a double click it
 * waits `DOUBLE_CLICK_SETTLE_MS` so a third click that selects the paragraph is not taken by a button that appeared under
 * the pointer. It opens where the pointer was released (a keyboard or touch selection: at its last line's end), its
 * left edge at that point and 6 px above it, kept 8 px inside the window. It never takes focus, and a press on it keeps
 * the selection (mousedown is held), so the text stays selected until an action takes it. It follows the text as its scroller scrolls, hides while the text is out of
 * `root`'s box, and closes on a press elsewhere, a changed selection, a resize or the window losing focus. A
 * selection that `accept` refuses (empty, outside the parts that may be quoted) offers nothing.
 */
import { Copy } from "lucide-react";
import { type ReactNode, type RefObject, useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { copyText } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { toast } from "../../stores/toast";
import { Button } from "./Button";

/** Shown at once, a double click's button would sit under the pointer and take the third click. */
export const DOUBLE_CLICK_SETTLE_MS = 500;
/** A selection made without a mouse (a touch screen's long press and handles) settles once it keeps still this long. */
const QUIET_SETTLE_MS = 600;

export interface SelectionAction {
	id: string;
	label: string;
	icon: ReactNode;
	/** `text`: the selected text; `button`: where the action was pressed, for a menu that opens from it. */
	run: (text: string, button: DOMRect, range: Range) => void;
}

/** The selection's text and range when it sits wholly inside `root`, else null. */
export function selectionWithin(root: HTMLElement): { text: string; range: Range } | null {
	const selection = window.getSelection();
	if (!selection || selection.isCollapsed || selection.rangeCount !== 1) return null;
	const range = selection.getRangeAt(0);
	if (!root.contains(range.commonAncestorContainer)) return null;
	const text = selection.toString().trim();
	return text ? { text, range } : null;
}

/** "Copy" for the selected text (Orca's `clipboard/SelectedTextCopyMenu.tsx`, MIT): every surface's bar offers it. */
export function useCopySelectionAction(): SelectionAction {
	const t = useT();
	return {
		id: "copy",
		label: t("common.copy"),
		icon: <Copy />,
		run: text =>
			void copyText(text).then(done =>
				toast(
					done
						? { variant: "success", message: t("common.copied") }
						: { variant: "error", message: t("common.copyFailed") },
				),
			),
	};
}

export function SelectionActions({
	rootRef,
	actions,
	enabled = true,
	accept = selectionWithin,
}: {
	rootRef: RefObject<HTMLElement | null>;
	actions: readonly SelectionAction[];
	enabled?: boolean;
	/** Reads the selection the actions are for; null offers nothing. */
	accept?: (root: HTMLElement) => { text: string; range: Range } | null;
}) {
	const t = useT();
	/** The offered selection, and where it opens relative to the selection's box (so it follows the text's scroll). */
	const [offer, setOffer] = useState<{ text: string; range: Range; dx: number; dy: number } | null>(null);
	const [anchor, setAnchor] = useState<{ x: number; y: number } | null>(null);
	const barRef = useRef<HTMLDivElement>(null);
	const acceptRef = useRef(accept);
	acceptRef.current = accept;

	useEffect(() => {
		const root = rootRef.current;
		if (!enabled || !root) return;
		let changed = false;
		let timer: number | undefined;
		let quiet: number | undefined;
		let mouseDown = false;
		let offered: string | null = null;
		const show = (next: { text: string; range: Range } | null, point: { x: number; y: number } | null = null) => {
			offered = next?.text ?? null;
			if (!next) {
				setOffer(null);
				return;
			}
			// Orca's anchor: the release point, else the end of the selection's last line.
			const held = next.range.getBoundingClientRect();
			const rects = next.range.getClientRects();
			const end = rects.length > 0 ? rects[rects.length - 1] : held;
			setOffer({
				...next,
				dx: (point?.x ?? end?.right ?? held.left) - held.left,
				dy: (point?.y ?? end?.top ?? held.top) - held.top,
			});
		};
		const close = () => {
			window.clearTimeout(timer);
			window.clearTimeout(quiet);
			show(null);
		};
		const settle = (delay: number, point: { x: number; y: number } | null = null) => {
			// A press or key that left the selection as it was (a scrollbar, a modifier) selected nothing new.
			if (!changed) return;
			changed = false;
			window.clearTimeout(timer);
			timer = window.setTimeout(() => show(acceptRef.current(root), point), delay);
		};
		const onPointerDown = (event: PointerEvent) => {
			if (event.pointerType === "mouse") mouseDown = true;
			if (event.target instanceof Node && barRef.current?.contains(event.target)) return;
			close();
			changed = false;
		};
		const onPointerEnd = (event: PointerEvent) => {
			if (event.pointerType === "mouse") mouseDown = false;
		};
		const onMouseUp = (event: MouseEvent) => {
			if (event.button === 0)
				settle(event.detail === 2 ? DOUBLE_CLICK_SETTLE_MS : 0, { x: event.clientX, y: event.clientY });
		};
		const onKeyUp = () => settle(0);
		const onSelectionChange = () => {
			changed = true;
			if (offered !== null && acceptRef.current(root)?.text !== offered) show(null);
			// A touch selection ends with no mouse or key release: it settles once it stops changing.
			window.clearTimeout(quiet);
			if (!mouseDown) quiet = window.setTimeout(() => settle(0), QUIET_SETTLE_MS);
		};
		document.addEventListener("pointerdown", onPointerDown, true);
		document.addEventListener("pointerup", onPointerEnd, true);
		document.addEventListener("pointercancel", onPointerEnd, true);
		document.addEventListener("selectionchange", onSelectionChange);
		window.addEventListener("mouseup", onMouseUp);
		document.addEventListener("keyup", onKeyUp);
		window.addEventListener("blur", close);
		window.addEventListener("resize", close);
		return () => {
			close();
			document.removeEventListener("pointerdown", onPointerDown, true);
			document.removeEventListener("pointerup", onPointerEnd, true);
			document.removeEventListener("pointercancel", onPointerEnd, true);
			document.removeEventListener("selectionchange", onSelectionChange);
			window.removeEventListener("mouseup", onMouseUp);
			document.removeEventListener("keyup", onKeyUp);
			window.removeEventListener("blur", close);
			window.removeEventListener("resize", close);
		};
	}, [enabled, rootRef]);

	// Keep the anchor while visible. The toolbar is unmounted outside the scroller.
	useLayoutEffect(() => {
		const root = rootRef.current;
		if (!offer || !root) {
			setAnchor(null);
			return;
		}
		const measure = () => {
			const now = offer.range.getBoundingClientRect();
			const x = now.left + offer.dx;
			const y = now.top + offer.dy;
			const box = root.getBoundingClientRect();
			setAnchor(x < box.left || x > box.right || y < box.top || y > box.bottom ? null : { x, y });
		};
		measure();
		document.addEventListener("scroll", measure, { capture: true, passive: true });
		return () => document.removeEventListener("scroll", measure, { capture: true });
	}, [offer, rootRef]);

	// Measure the layout box after every mount (including a scroll back into view), before paint.
	useLayoutEffect(() => {
		const bar = barRef.current;
		if (!anchor || !bar) return;
		const { offsetWidth: width = 0, offsetHeight: height = 0 } = bar;
		const margin = 8;
		const above = anchor.y - height - 6;
		const top = above < margin ? anchor.y + 6 : above;
		bar.style.left = `${Math.max(margin, Math.min(anchor.x, window.innerWidth - width - margin))}px`;
		bar.style.top = `${Math.max(margin, Math.min(top, window.innerHeight - height - margin))}px`;
	});

	if (!offer || !anchor || actions.length === 0) return null;
	return createPortal(
		<div
			className="omp-floating omp-pop-in no-drag fixed z-(--sc-z-popover) flex w-max max-w-[calc(100vw-1rem)] flex-wrap gap-0.5 rounded-(--sc-radius-md) border border-(--sc-line) p-0.5"
			data-selection-actions
			onMouseDown={event => event.preventDefault()}
			ref={barRef}
			aria-label={t("selectionActions.label")}
			role="toolbar"
		>
			{actions.map(action => (
				<Button
					icon={action.icon}
					key={action.id}
					onClick={event => {
						const { text, range } = offer;
						const button = event.currentTarget.getBoundingClientRect();
						// Taken or not, the offer is spent.
						setOffer(null);
						action.run(text, button, range);
					}}
					size="sm"
					variant="ghost"
				>
					{action.label}
				</Button>
			))}
		</div>,
		document.body,
	);
}
