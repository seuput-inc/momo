/**
 * The keyboard focus across a switch between the docked list and the drawer (a window crossing 800 px, or 860 px
 * under a finger): the list that held the focus goes away with it, and the browser would drop it on the page. The
 * list or rail that takes its place takes it on the same item (a session row, a page, the search button), else the
 * toggle that shows the list again: the rail's Sessions, or the ☰ of a drawer. Rides in the session list's chunk with
 * the lists it serves (Sidebar.tsx, SidebarRail.tsx).
 */
import { type RefObject, useLayoutEffect, useRef } from "react";
import { useT } from "../../../lib/i18n";

/** The attributes that name the same item in either list, most specific first. */
const SAME_ITEM = ["data-roving-item", "data-sidebar-nav-row", "aria-label"] as const;

interface Handed {
	attribute: string;
	value: string;
}

/** What held the focus in a list that went away, until a list that comes takes it or the next frame gives it up. */
let handed: Handed | null = null;

const shown = (element: Element | null): element is HTMLElement =>
	element instanceof HTMLElement && element.getClientRects().length > 0;

/** The element under `root` whose `attribute` is `value` (compared, never put into a selector). */
function withAttribute(root: ParentNode, attribute: string, value: string): HTMLElement | undefined {
	return [...root.querySelectorAll<HTMLElement>(`[${attribute}]`)].find(
		item => item.getAttribute(attribute) === value,
	);
}

/**
 * Hands the focus on when the list `root` holds goes away with it, and takes a focus a list that went away handed on.
 * Called by every list that can take the place of another: the docked list, the drawer's, the rail.
 */
export function useListFocusHandoff(root: RefObject<HTMLElement | null>): void {
	const t = useT();
	const toggles = useRef<string[]>([]);
	toggles.current = [t("shell.openMenu"), t("titlebar.toggleSidebar")];
	useLayoutEffect(() => {
		const element = root.current;
		const pending = handed;
		const match = element && pending ? withAttribute(element, pending.attribute, pending.value) : undefined;
		if (match) {
			handed = null;
			match.focus({ preventScroll: true });
		}
		return () => {
			const active = document.activeElement;
			if (!element || !(active instanceof HTMLElement) || !element.contains(active)) return;
			const attribute = SAME_ITEM.find(name => active.hasAttribute(name));
			const mine: Handed | null = attribute ? { attribute, value: active.getAttribute(attribute) ?? "" } : null;
			handed = mine;
			// Nothing took it by the next frame (no list came, or none holds the item): the toggle, if the focus is lost.
			requestAnimationFrame(() => {
				if (handed !== mine) return;
				handed = null;
				if (document.activeElement && document.activeElement !== document.body) return;
				const labelled = toggles.current.map(label => withAttribute(document, "aria-label", label) ?? null);
				[document.querySelector('[data-app-rail-item="sessions"]'), ...labelled]
					.find(shown)
					?.focus({ preventScroll: true });
			});
		};
	}, [root]);
}
