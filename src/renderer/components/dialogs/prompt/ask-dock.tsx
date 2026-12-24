/**
 * Composer dock slots (`AskDockSlot` above, `BelowEditorDockSlot` below) and
 * room measurement preserving the transcript floor (`TRANSCRIPT_FLOOR_PX`).
 */

import { createContext, useContext, useLayoutEffect, useRef, useSyncExternalStore } from "react";
import { useSessionRuntime } from "../../../stores/session-runtime-context";

/** The dock another view lends a session's card, and whose card it is (`from`, empty where that view says so itself). */
export const ForeignPrompt = createContext<{ dockTabId: string; from: string } | null>(null);

type DockPlace = "above" | "below";
const docks: Record<DockPlace, Map<string | null, HTMLElement>> = { above: new Map(), below: new Map() };
const listeners = new Set<() => void>();
const notify = () => {
	for (const listener of listeners) listener();
};
const subscribe = (listener: () => void) => {
	listeners.add(listener);
	return () => listeners.delete(listener);
};

function useDockRegistration(place: DockPlace, id?: string) {
	const runtimeTabId = useSessionRuntime()?.tabId ?? null;
	const tabId = id ?? runtimeTabId;
	const ref = useRef<HTMLDivElement>(null);
	useLayoutEffect(() => {
		const element = ref.current;
		if (!element) return;
		docks[place].set(tabId, element);
		notify();
		return () => {
			if (docks[place].get(tabId) === element) docks[place].delete(tabId);
			notify();
		};
	}, [place, tabId]);
	return ref;
}

const TRANSCRIPT_FLOOR_PX = 240;
const CARD_KEEP_PX = 240;

export interface PromptRoom {
	card: number;
	dock: number | null;
}

const layoutHeight = (element: Element, style = getComputedStyle(element)) => Number.parseFloat(style.height) || 0;

function fixedRows(container: Element, skip: ReadonlyArray<Element | null>): number {
	let sum = 0;
	for (const child of container.children) {
		if (!(child instanceof HTMLElement) || skip.some(element => element && child.contains(element))) continue;
		const style = getComputedStyle(child);
		if (style.flexGrow !== "0" || style.position === "absolute" || style.position === "fixed") continue;
		sum +=
			layoutHeight(child, style) +
			(Number.parseFloat(style.marginTop) || 0) +
			(Number.parseFloat(style.marginBottom) || 0);
	}
	return sum;
}

export function measurePromptRoom(askDock: HTMLElement): PromptRoom | null {
	const pane = askDock.closest<HTMLElement>(".omp-session-pane");
	const composer = askDock.closest<HTMLElement>(".omp-composer-region");
	if (!pane || !composer) return null;
	const dock = pane.querySelector<HTMLElement>("[data-workspace-dock]");
	const dockRegion = dock?.closest<HTMLElement>(".omp-composer-region") ?? dock ?? null;
	const column = dockRegion?.parentElement;
	const columnRows = column && column !== pane ? fixedRows(column, [dockRegion]) : 0;
	const scroller = dock?.querySelector<HTMLElement>('[data-testid="workspace-dock"]');
	const dockRows = dockRegion ? layoutHeight(dockRegion) - (scroller ? layoutHeight(scroller) : 0) : 0;
	const ask = layoutHeight(askDock);
	const card = askDock.querySelector<HTMLElement>("[data-prompt-card]");
	const cardHeight = card ? layoutHeight(card) : 0;
	let natural = cardHeight;
	for (const part of card?.children ?? []) natural += part.scrollHeight - part.clientHeight;
	const composerBox = layoutHeight(composer) - ask;
	const room =
		pane.clientHeight -
		fixedRows(pane, [composer, dockRegion]) -
		columnRows -
		dockRows -
		composerBox -
		(ask - cardHeight);
	const atFloor = room - TRANSCRIPT_FLOOR_PX;
	return {
		card: Math.floor(
			card && natural <= CARD_KEEP_PX
				? Math.max(atFloor, Math.min(CARD_KEEP_PX, room + columnRows + dockRows))
				: atFloor,
		),
		dock: card ? Math.max(0, Math.floor(atFloor - cardHeight)) : null,
	};
}

export function AskDockSlot() {
	const ref = useDockRegistration("above");
	useLayoutEffect(() => {
		const element = ref.current;
		const pane = element?.closest<HTMLElement>(".omp-session-pane");
		const region = element?.closest<HTMLElement>(".omp-composer-region");
		if (!element || !pane || !region || typeof ResizeObserver === "undefined") return;
		const column = pane.querySelector("[data-workspace-dock]")?.closest(".omp-composer-region")?.parentElement;
		let frame = 0;
		const write = () => {
			frame = 0;
			const room = measurePromptRoom(element);
			if (room === null) element.style.removeProperty("--sc-prompt-room");
			else element.style.setProperty("--sc-prompt-room", `${room.card}px`);
			const dock = pane.querySelector<HTMLElement>("[data-workspace-dock]");
			if (!dock) return;
			if (room === null || room.dock === null) dock.style.removeProperty("--sc-dock-room");
			else dock.style.setProperty("--sc-dock-room", `${room.dock}px`);
			dock.toggleAttribute("data-dock-yielded", room?.dock === 0);
		};
		const schedule = () => {
			if (frame === 0) frame = requestAnimationFrame(write);
		};
		const observer = new ResizeObserver(schedule);
		observer.observe(pane);
		observer.observe(region);
		const rows = new MutationObserver(records => {
			for (const record of records) {
				for (const node of record.addedNodes) if (node instanceof Element) observer.observe(node);
				for (const node of record.removedNodes) if (node instanceof Element) observer.unobserve(node);
			}
			schedule();
		});
		if (column) {
			for (const row of column.children) observer.observe(row);
			rows.observe(column, { childList: true });
		}
		write();
		return () => {
			cancelAnimationFrame(frame);
			observer.disconnect();
			rows.disconnect();
			const dock = pane.querySelector<HTMLElement>("[data-workspace-dock]");
			dock?.style.removeProperty("--sc-dock-room");
			dock?.removeAttribute("data-dock-yielded");
		};
	}, [ref]);
	return <div className="omp-ask-dock" ref={ref} />;
}

/** A dock of its own (`id`, a `ForeignPrompt.dockTabId`): where a view that is no session's pane shows a session's card. */
export function AskDock({ id }: { id: string }) {
	return <div className="omp-ask-dock" ref={useDockRegistration("above", id)} />;
}

export function BelowEditorDockSlot() {
	return <div className="omp-below-editor-dock" ref={useDockRegistration("below")} />;
}

export function useAskDock(): HTMLElement | null {
	const foreign = useContext(ForeignPrompt);
	const runtimeTabId = useSessionRuntime()?.tabId ?? null;
	const tabId = foreign?.dockTabId ?? runtimeTabId;
	return useSyncExternalStore(subscribe, () => docks.above.get(tabId) ?? null);
}

export function useBelowEditorDock(): HTMLElement | null {
	const tabId = useSessionRuntime()?.tabId ?? null;
	return useSyncExternalStore(subscribe, () => docks.below.get(tabId) ?? null);
}
