/**
 * Menus — a short list of ACTIONS (or toggles) that closes on choice.
 *
 * - `ContextMenu`: portal-rendered at cursor/trigger coordinates, with full
 *   keyboard support (arrows navigate, Enter selects, Escape closes) and
 *   outside-press, outside-scroll and window-resize dismissal. Right-click
 *   surfaces open it at the pointer (anchorFromEvent), the context-menu key
 *   and Shift+F10 under the focused element (anchorFromMenuKey).
 * - `MenuButton`: a button that opens the same menu under itself (⋯ menus,
 *   "more actions", overflow toolbars).
 * - `MenuSurface` / `MenuItemView`: the visuals, for the style guide.
 *
 * Rules: ≤ ~10 items, verbs first; destructive items last and `danger`;
 * shortcuts via `shortcut` (rendered as Kbd), never inside the label; items
 * that toggle a setting set `checked` (menuitemcheckbox). Choosing a value
 * from data (models, sessions) is a picker, not a menu; a form value with
 * few static options is a Select.
 *
 * An item's `tooltip` (or, while it is `disabled`, its `disabledReason`) is the kit Tooltip beside the item on hover
 * and on keyboard focus; in the touch action sheet, where nothing hovers, it is the item's muted last line. A disabled
 * item stays in the DOM as `aria-disabled` and never fires (Enter and Space do nothing); the arrows land on it when it
 * has a `disabledReason`, so the keyboard reaches the reason too, and skip it when it has none.
 */

import { Check, type LucideIcon } from "lucide-react";
import {
	type CSSProperties,
	Fragment,
	type ReactElement,
	type KeyboardEvent as ReactKeyboardEvent,
	type ReactNode,
	useEffect,
	useLayoutEffect,
	useRef,
	useState,
} from "react";
import { useBackLayer } from "../../hooks/use-back-layer";
import { useShellInput } from "../../hooks/use-shell-mode";
import { cx } from "../../lib/format";
import { isImeKeyEvent } from "../../lib/ime";
import { motionPlay } from "../../lib/motion";
import { Button, type ButtonVariant } from "./Button";
import { isTopmostDialog, registerDialogLayer } from "./dialog-layer";
import { focusNear, placeOf } from "./focus-place";
import { IconButton, type IconButtonSize } from "./IconButton";
import { Kbd } from "./Kbd";
import { OverlayPortal } from "./OverlayPortal";
import { SheetHandle } from "./Sheet";
import { Tooltip, type TooltipSide } from "./Tooltip";

export interface ContextMenuItem {
	/** Stable id for keyboard focus tracking. */
	id: string;
	label: string;
	description?: string;
	icon?: LucideIcon;
	/** A color dot in the icon's place (a color choice), drawn by components.css from `data-device-color`. */
	swatch?: string;
	/** Right-aligned, non-interactive value. Live hints mount only while the menu is open. */
	hint?: string | ReactElement;
	/** macOS-spelled shortcut, rendered as Kbd. */
	shortcut?: string;
	/** Toggle item: renders a check and role="menuitemcheckbox". */
	checked?: boolean;
	/** Danger styling (destructive actions like delete). */
	danger?: boolean;
	/** Disabled items render but never fire. */
	disabled?: boolean;
	/** Why a disabled item cannot be chosen now: its tooltip, or its last line in the touch sheet. */
	disabledReason?: string;
	/** What an enabled item does in more words than its label: its tooltip, or its last line in the touch sheet. */
	tooltip?: string;
	/** Starts a new group: a divider renders above this item (ignored on the first). */
	separatorBefore?: boolean;
	/** `altKey`: Option/Alt was held while choosing (click or Enter); an item may read it as the variant of its action. */
	onSelect: (modifiers?: MenuSelectModifiers) => void;
}

export interface MenuSelectModifiers {
	altKey: boolean;
}

/** Wheel events closer together than this are one scroll gesture (its momentum included). */
export const WHEEL_GESTURE_GAP_MS = 150;

/** When the person's wheel last turned in a document (`trackWheel`): a menu opening mid-scroll knows that scroll. */
const wheelSeen = new WeakMap<Document, number>();
function trackWheel(doc: Document): void {
	if (wheelSeen.has(doc)) return;
	wheelSeen.set(doc, Number.NEGATIVE_INFINITY);
	doc.addEventListener("wheel", () => wheelSeen.set(doc, performance.now()), { capture: true, passive: true });
}
// From the start, so the first menu already knows a scroll under way when it opens.
if (typeof document !== "undefined") trackWheel(document);

export type MenuAlign = "start" | "end";
export type MenuSide = "above" | "below" | "right";

interface ContextMenuProps {
	items: ContextMenuItem[];
	/** Viewport x of the menu's left edge (align "start") or right edge (align "end"). */
	x: number;
	y: number;
	/** Viewport y the menu's bottom edge may rest on when it does not fit below `y` (its trigger's top). */
	above?: number;
	align?: MenuAlign;
	ariaLabel?: string;
	side?: MenuSide;
	onClose: () => void;
	/** A touch sheet that must not take focus from the control it came from (the composer's field keeps the keyboard). */
	keepFocus?: boolean;
}

/** Menu panel visuals. */
export function MenuSurface({
	className,
	style,
	children,
}: {
	className?: string;
	style?: CSSProperties;
	children: ReactNode;
}) {
	return (
		<div
			className={cx(
				"omp-floating min-w-48 max-w-[min(20rem,calc(100vw-1rem))] max-h-[calc(100dvh-1rem)] overflow-y-auto rounded-(--sc-radius-lg) border border-(--sc-line) p-1",
				className,
			)}
			style={style}
		>
			{children}
		</div>
	);
}

/** A muted line under an item's label; it wraps at word boundaries, never inside a Korean word ("가져 / 오기"). */
const MENU_ITEM_LINE = "mt-0.5 block text-sc-xs font-normal text-pretty break-keep text-(--sc-text-muted)";

/** Inner layout of one menu item (icon or check · label + description + `note` · hint/shortcut). */
export function MenuItemView({ item, note }: { item: Omit<ContextMenuItem, "onSelect" | "id">; note?: string }) {
	const Icon = item.icon;
	const showCheckColumn = item.checked !== undefined;
	return (
		<>
			{item.swatch !== undefined && (
				<span aria-hidden className="omp-menu-swatch" data-device-color={item.swatch || undefined} />
			)}
			{Icon && (
				<Icon
					aria-hidden
					className={cx(
						"size-(--sc-icon-sm) shrink-0",
						item.danger ? "text-(--sc-danger)" : "text-(--sc-text-muted)",
					)}
				/>
			)}
			<span className="min-w-0 flex-1">
				<span className="block break-words">{item.label}</span>
				{item.description && <span className={MENU_ITEM_LINE}>{item.description}</span>}
				{note && <span className={MENU_ITEM_LINE}>{note}</span>}
			</span>
			{showCheckColumn && (
				<Check
					aria-hidden
					className={cx("size-(--sc-icon-sm) shrink-0 text-(--sc-text-secondary)", !item.checked && "invisible")}
				/>
			)}
			{item.hint && <span className="shrink-0 text-sc-xs text-(--sc-text-muted)">{item.hint}</span>}
			{item.shortcut && <Kbd shortcut={item.shortcut} />}
		</>
	);
}

/** Item row classes; `active` is the keyboard/pointer highlight. */
export function menuItemClasses(item: Pick<ContextMenuItem, "danger" | "disabled">, active: boolean): string {
	return cx(
		"flex min-h-9 w-full items-center gap-2.5 rounded-(--sc-radius-md) px-2.5 py-1.5 text-left text-sc-md",
		item.danger ? "text-(--sc-danger)" : "text-(--sc-text)",
		active && (item.danger ? "bg-(--sc-danger-soft)" : "bg-(--sc-selected)"),
		item.disabled && "cursor-not-allowed opacity-50",
	);
}

/** One item: a Tooltip carries its `tooltip` (or reason) in the popover, its last line carries it in the touch sheet. */
function MenuItemButton({
	item,
	active,
	sheet,
	onHover,
}: {
	item: ContextMenuItem;
	active: boolean;
	sheet: boolean;
	onHover: () => void;
}) {
	const more = item.disabled ? item.disabledReason : item.tooltip;
	const button = (
		<button
			aria-checked={item.checked}
			aria-disabled={item.disabled || undefined}
			className={menuItemClasses(item, active)}
			data-menu-item
			onClick={event => {
				if (item.disabled) return;
				item.onSelect({ altKey: event.altKey });
			}}
			onMouseDown={item.disabled ? event => event.preventDefault() : undefined}
			onMouseEnter={onHover}
			role={item.checked === undefined ? "menuitem" : "menuitemcheckbox"}
			type="button"
		>
			<MenuItemView item={item} note={sheet ? more : undefined} />
		</button>
	);
	if (sheet || !more) return button;
	return (
		<Tooltip content={more} side="right">
			{button}
		</Tooltip>
	);
}

export function ContextMenu({
	items,
	x,
	y,
	above,
	align = "start",
	side = "below",
	ariaLabel,
	keepFocus = false,
	onClose,
}: ContextMenuProps) {
	const menuRef = useRef<HTMLDivElement>(null);
	const overlayRef = useRef<HTMLDivElement>(null);
	// Whoever closes the menu unmounts it: it leaves a copy that plays the exit where it stood.
	useLayoutEffect(() => () => motionPlay()?.leaveGhost(overlayRef.current ?? menuRef.current), []);
	const sheet = useShellInput() === "touch" && side !== "right";
	// The system back gesture dismisses the sheet.
	useBackLayer(sheet, onClose);
	const [activeIndex, setActiveIndex] = useState(() => items.findIndex(item => !item.disabled));

	// Place inside the viewport before paint (menu size is content-driven). It
	// renders at the origin first so its width is never squeezed by the space
	// right of the anchor, and is measured by its layout box: the pop-in
	// animation starts scaled down, and a scaled measure lets the grown menu
	// overrun the edge. React never rewrites the constant origin style, so the
	// position set here stands.
	useLayoutEffect(() => {
		const el = menuRef.current;
		if (!el || sheet) return;
		el.style.left = "0px";
		el.style.top = "0px";
		// DOMs without layout (linkedom) leave these undefined: treat as 0.
		const { offsetWidth: width = 0, offsetHeight: height = 0 } = el;
		const left = Math.min(align === "end" ? x - width : x, window.innerWidth - width - 8);
		const fitsBelow = y + height <= window.innerHeight - 8;
		const top =
			(side === "above" || !fitsBelow) && above !== undefined && above - height >= 8
				? above - height
				: Math.min(y, window.innerHeight - height - 8);
		el.style.left = `${Math.max(8, left)}px`;
		el.style.top = `${Math.max(8, top)}px`;
		// Grows from the corner its trigger is at: the edge the menu lines up with, on the side facing the anchor.
		el.style.setProperty("--sc-pop-origin", `${align === "end" ? "right" : "left"} ${top < y ? "bottom" : "top"}`);
	}, [x, y, above, align, side, sheet]);

	const onCloseRef = useRef(onClose);
	onCloseRef.current = onClose;
	const sheetRef = useRef(sheet);
	sheetRef.current = sheet;

	useEffect(() => {
		// Restore focus to the element that opened the menu — unmounting the
		// focused item otherwise drops focus to <body>. The restore runs ONLY
		// on unmount (onClose is read through a ref): re-running per render
		// would steal focus back to the trigger while the menu stays open. An
		// item that moved focus on purpose (a picker or overlay it opened, which
		// focused its own field as it mounted) keeps it.
		const restore = document.activeElement instanceof HTMLElement ? document.activeElement : null;
		const restorePlace = placeOf(restore);
		const panel = menuRef.current;
		const unregisterLayer = registerDialogLayer(panel);
		const onDown = (event: PointerEvent) => {
			// The trigger opens this menu from `click`, so its preceding pointerdown
			// has already finished before this effect is installed. Listening for the
			// next pointer press avoids treating the opening click itself as an
			// outside dismissal while still closing before a later outside click.
			if (!menuRef.current?.contains(event.target as globalThis.Node | null)) onCloseRef.current();
		};
		const onKey = (event: KeyboardEvent) => {
			if (isImeKeyEvent(event) || !isTopmostDialog(panel)) return;
			if (event.key === "Escape") {
				event.preventDefault();
				event.stopImmediatePropagation();
				onCloseRef.current();
				return;
			}
			// Tab leaves an open menu for background controls while it stays
			// visible — close instead, per menu-button behavior.
			if (event.key === "Tab") {
				event.preventDefault();
				onCloseRef.current();
			}
		};
		// A popover stands where its anchor was: scrolling what is under it (the person's wheel or trackpad, never the
		// page's own scrolling, such as a transcript following its tail) or resizing the window moves the anchor away,
		// so the menu closes, as a native menu does. The touch sheet sits at the bottom and stays.
		// A trackpad's momentum keeps sending wheel events after the fingers lift: a stream already under way when the
		// menu opened (its last event within WHEEL_GESTURE_GAP_MS of the opening, and each next one as close) is that
		// scroll's tail, not a new one. A wheel that starts after the menu opened is new, however soon.
		trackWheel(document);
		let lastWheel = wheelSeen.get(document) ?? Number.NEGATIVE_INFINITY;
		let inherited = performance.now() - lastWheel <= WHEEL_GESTURE_GAP_MS;
		const onWheel = (event: WheelEvent) => {
			const now = performance.now();
			if (now - lastWheel > WHEEL_GESTURE_GAP_MS) inherited = false;
			lastWheel = now;
			if (inherited || sheetRef.current || menuRef.current?.contains(event.target as globalThis.Node | null)) return;
			onCloseRef.current();
		};
		const onResize = () => {
			if (!sheetRef.current) onCloseRef.current();
		};
		document.addEventListener("pointerdown", onDown);
		document.addEventListener("keydown", onKey, true);
		document.addEventListener("wheel", onWheel, { capture: true, passive: true });
		window.addEventListener("resize", onResize);
		return () => {
			document.removeEventListener("pointerdown", onDown);
			document.removeEventListener("keydown", onKey, true);
			document.removeEventListener("wheel", onWheel, { capture: true });
			window.removeEventListener("resize", onResize);
			unregisterLayer();
			const focused = document.activeElement;
			const dropped = !focused || focused === document.body || panel?.contains(focused) === true;
			if (!dropped) return;
			if (restore?.isConnected) restore.focus();
			else focusNear(restorePlace, panel ?? null);
		};
	}, []);

	// Focus the active item whenever the menu opens or the index moves (a `keepFocus` sheet leaves focus where it is).
	useEffect(() => {
		if (keepFocus) return;
		menuRef.current?.querySelectorAll<HTMLButtonElement>("[data-menu-item]")[activeIndex]?.focus();
	}, [activeIndex, keepFocus]);

	// The arrows land on every enabled item, and on a disabled one that says why (its reason shows on focus).
	const step = (delta: number) => {
		setActiveIndex(current => {
			for (let i = 1; i <= items.length; i++) {
				const next = (current + delta * i + items.length) % items.length;
				const item = items[next];
				if (item && (!item.disabled || item.disabledReason)) return next;
			}
			return current;
		});
	};

	const list = (
		<MenuSurface
			className={sheet ? "omp-action-sheet-list" : items.some(item => item.description) ? "min-w-64" : undefined}
			style={
				side === "right"
					? { backgroundColor: "var(--sc-surface-popover)" }
					: side === "above" && !sheet
						? { maxHeight: "min(60vh, calc(100dvh - 1rem))" }
						: undefined
			}
		>
			{items.map((item, index) => (
				<Fragment key={item.id}>
					{item.separatorBefore && index > 0 && <div className="mx-2 my-1 h-px bg-(--sc-line)" role="separator" />}
					<MenuItemButton
						active={index === activeIndex}
						item={item}
						onHover={() => {
							if (!item.disabled) setActiveIndex(index);
						}}
						sheet={sheet}
					/>
				</Fragment>
			))}
		</MenuSurface>
	);
	const onMenuKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
		if (isImeKeyEvent(event)) return;
		if (event.key === "ArrowDown") {
			event.preventDefault();
			step(1);
		} else if (event.key === "ArrowUp") {
			event.preventDefault();
			step(-1);
		} else if (event.key === "Enter") {
			event.preventDefault();
			const item = items[activeIndex];
			if (item && !item.disabled) item.onSelect({ altKey: event.altKey });
		}
	};

	// A finger opened it (long press, ⋯): a bottom action sheet with 48 px rows, not a popover at the fingertip.
	if (sheet) {
		return (
			<OverlayPortal
				className="omp-action-sheet-overlay omp-fade-in"
				ref={overlayRef}
				data-action-sheet=""
				onMouseDown={keepFocus ? event => event.preventDefault() : undefined}
				role="presentation"
			>
				<div
					aria-label={ariaLabel}
					className="omp-action-sheet omp-sheet-in-bottom"
					onKeyDown={onMenuKeyDown}
					ref={menuRef}
					role="menu"
				>
					<SheetHandle onClose={onClose} panelRef={menuRef} />
					{list}
				</div>
			</OverlayPortal>
		);
	}
	return (
		<OverlayPortal
			aria-label={ariaLabel}
			className="omp-pop-in fixed z-(--sc-z-popover)"
			onKeyDown={onMenuKeyDown}
			ref={menuRef}
			role="menu"
			style={{ left: 0, top: 0 }}
		>
			{list}
		</OverlayPortal>
	);
}

/** Cursor-anchored menu state for right-click surfaces. */
export interface ContextMenuAnchor {
	x: number;
	y: number;
}

export function anchorFromEvent(event: {
	clientX: number;
	clientY: number;
	preventDefault(): void;
}): ContextMenuAnchor {
	event.preventDefault();
	return { x: event.clientX, y: event.clientY };
}

/**
 * The keyboard's way to a row menu (the context-menu key, Shift+F10): the anchor under the focused element, or null
 * for any other key. Takes the key, so the browser's own menu never opens beside the row's.
 */
export function anchorFromMenuKey(event: {
	key: string;
	shiftKey: boolean;
	currentTarget: Element;
	preventDefault(): void;
}): ContextMenuAnchor | null {
	if (event.key !== "ContextMenu" && !(event.key === "F10" && event.shiftKey)) return null;
	event.preventDefault();
	const rect = event.currentTarget.getBoundingClientRect();
	return {
		x: Number.isFinite(rect.left) ? rect.left : 8,
		y: (Number.isFinite(rect.bottom) ? rect.bottom : 40) + 4,
	};
}

export interface MenuButtonProps {
	"aria-current"?: "page";
	items: ContextMenuItem[];
	/** Accessible name of the trigger (and the menu). */
	label: string;
	/** Icon-only trigger when set without `children`. */
	icon?: ReactNode;
	/** Visible trigger text; renders a Button. */
	children?: ReactNode;
	variant?: ButtonVariant;
	size?: IconButtonSize;
	/** Which trigger edge the menu lines up with. */
	align?: MenuAlign;
	/** Right opens beside the trigger on pointer and touch. Above prefers the space over it. */
	side?: MenuSide;
	disabled?: boolean;
	/** The trigger and its sheet keep focus where it is (touch): see ContextMenu `keepFocus`. */
	keepFocus?: boolean;
	className?: string;
	/** The trigger's tab stop, for a trigger in a roving group (the left rail's Help). */
	tabIndex?: number;
	/** Where an icon-only trigger's tooltip opens. */
	tooltipSide?: TooltipSide;
}

/**
 * A trigger that opens a ContextMenu below itself. Selecting an item closes
 * the menu and returns focus to the trigger.
 */
export function MenuButton({
	items,
	label,
	icon,
	children,
	variant,
	size = "md",
	align = "start",
	side = "below",
	disabled,
	keepFocus = false,
	className,
	tabIndex,
	tooltipSide,
	...buttonAttributes
}: MenuButtonProps) {
	const [anchor, setAnchor] = useState<(ContextMenuAnchor & { above?: number }) | null>(null);
	// A press on the trigger while open closes the menu (outside press); the
	// click that follows must not reopen it.
	const swallowClickRef = useRef(false);
	// A resized window closes the open menu (ContextMenu), so a rail that places More in another slot never leaves it
	// hanging where the trigger was.
	const open = anchor !== null;
	const triggerProps = {
		...buttonAttributes,
		"aria-expanded": open,
		"aria-haspopup": "menu" as const,
		className,
		disabled,
		tabIndex,
		onMouseDown: keepFocus ? (event: { preventDefault: () => void }) => event.preventDefault() : undefined,
		onPointerDown: () => {
			swallowClickRef.current = open;
		},
		onClick: (event: { currentTarget: HTMLElement }) => {
			if (swallowClickRef.current) {
				swallowClickRef.current = false;
				return;
			}
			const rect = event.currentTarget.getBoundingClientRect();
			setAnchor(
				side === "right"
					? { x: rect.right + 8, y: rect.top }
					: { x: align === "end" ? rect.right : rect.left, y: rect.bottom + 4, above: rect.top - 4 },
			);
		},
	};
	return (
		<>
			{children === undefined ? (
				<IconButton
					{...triggerProps}
					icon={icon}
					label={label}
					size={size}
					tooltipSide={tooltipSide}
					variant={variant ?? "ghost"}
				/>
			) : (
				<Button
					{...triggerProps}
					aria-label={label}
					icon={icon}
					size={size === "inline" ? "sm" : size}
					variant={variant ?? "secondary"}
				>
					{children}
				</Button>
			)}
			{anchor && (
				<ContextMenu
					above={anchor.above}
					align={align}
					ariaLabel={label}
					side={side}
					items={items.map(item => ({
						...item,
						onSelect: modifiers => {
							setAnchor(null);
							item.onSelect(modifiers);
						},
					}))}
					onClose={() => setAnchor(null)}
					keepFocus={keepFocus}
					x={anchor.x}
					y={anchor.y}
				/>
			)}
		</>
	);
}
