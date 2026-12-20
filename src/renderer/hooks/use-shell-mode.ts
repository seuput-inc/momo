/**
 * The shell mode of a web page (mobile web, design §6.1): which of the three layouts the window gets and
 * whether touch is the main input. It only exists in the web build (`html[data-platform="web"]`, set by the
 * page's boot before React mounts) or behind an explicit dev flag; an Electron window keeps `null` — the
 * desktop layout and its compact rules — however narrow it is made.
 *
 *   phone             width < 600, or a short landscape window (height < 500 before the keyboard opens)
 *   tablet-portrait   not a phone, width < 1000 (the old COMPACT_SHELL_QUERY)
 *   tablet-landscape  width ≥ 1000: the docked desktop layout
 *
 * While mounted, `useShellMode()` mirrors the answer onto `<html data-shell data-input>` (and tracks the
 * on-screen keyboard into `--kb-inset`, long presses into `contextmenu`, the back gesture into sheet closing),
 * so CSS and code branch on one source.
 *
 * Dev flag: `?shell=1` (or `localStorage["omp.shell"] = "1"`) turns the mode on in any browser or window;
 * `?shell=phone|tablet-portrait|tablet-landscape` also pins the mode, `?input=touch|mouse` the input.
 */

import { useEffect, useSyncExternalStore } from "react";
import { startBackLayers } from "../lib/back-layer";
import { startKeyboardInset } from "../lib/keyboard-inset";
import { startLongPressMenu } from "../lib/long-press-menu";
import {
	isDrawerMode,
	PHONE_QUERY,
	SHELL_MODES,
	type ShellMode,
	shellModeFor,
	TABLET_DRAWER_QUERY,
	TABLET_PORTRAIT_QUERY,
	TOUCH_QUERY,
} from "./shell-queries";

export type ShellInput = "touch" | "mouse";

const QUERIES = [PHONE_QUERY, TABLET_PORTRAIT_QUERY, TOUCH_QUERY, TABLET_DRAWER_QUERY] as const;

const DEV_KEY = "omp.shell";

interface Snapshot {
	mode: ShellMode | null;
	input: ShellInput | null;
	/** A portrait tablet wide enough to dock the session list (not `TABLET_DRAWER_QUERY`). */
	listDocked: boolean;
	/** The compact chrome (the panel's short view names, stacked terminal panes, the Preview's folded toolbar): an
	 *  Electron window under 1000 px, or any web mode but tablet-landscape. The panel docks either way (side-widths.ts). */
	compact: boolean;
}

/** The URL and storage do not change under a page: read once (tests call `resetShellModeForTests`). */
let devParams: { shell: string | null; input: string | null } | undefined;

function dev(): { shell: string | null; input: string | null } {
	if (devParams) return devParams;
	try {
		const query = new URLSearchParams(window.location.search);
		devParams = { shell: query.get("shell") ?? window.localStorage.getItem(DEV_KEY), input: query.get("input") };
	} catch {
		devParams = { shell: null, input: null };
	}
	return devParams;
}

/** Whether this window uses the mobile shell at all: the web build, or the dev flag. */
export function shellActive(): boolean {
	if (typeof document === "undefined") return false;
	if (document.documentElement.dataset.platform === "web") return true;
	const flag = dev().shell;
	return flag !== null && flag !== "" && flag !== "0" && flag !== "off";
}

function matches(query: string): boolean {
	return typeof window.matchMedia === "function" && window.matchMedia(query).matches;
}

function compute(keepTablet = false): Snapshot {
	// In an Electron window only `compact` moves; it is in the snapshot so `refresh` tells its readers.
	if (!shellActive()) return { mode: null, input: null, listDocked: false, compact: matches(TABLET_PORTRAIT_QUERY) };
	const { shell, input } = dev();
	const mode =
		SHELL_MODES.find(candidate => candidate === shell) ??
		shellModeFor(!keepTablet && matches(PHONE_QUERY), matches(TABLET_PORTRAIT_QUERY));
	return {
		mode,
		input: input === "touch" || input === "mouse" ? input : matches(TOUCH_QUERY) ? "touch" : "mouse",
		listDocked: mode === "tablet-portrait" && !matches(TABLET_DRAWER_QUERY),
		compact: mode !== "tablet-landscape",
	};
}

// One set of media listeners for the whole app, however many components read the mode (tooltips are everywhere).
const listeners = new Set<() => void>();
let attached: Snapshot | null = null;
let detach: (() => void) | null = null;

function refresh(keepTablet: boolean): void {
	const next = compute(keepTablet);
	if (
		attached &&
		attached.mode === next.mode &&
		attached.input === next.input &&
		attached.listDocked === next.listDocked &&
		attached.compact === next.compact
	)
		return;
	attached = next;
	for (const listener of listeners) listener();
}

function subscribe(listener: () => void): () => void {
	listeners.add(listener);
	if (listeners.size === 1) {
		attached = compute();
		if (typeof window.matchMedia === "function") {
			const lists = QUERIES.map(query => window.matchMedia(query));
			// resizes-content can cross the short-landscape breakpoint before keyboard-inset
			// marks the keyboard open. Switching to a phone then unmounts the focused sidebar.
			// Track width even within a breakpoint: rotating while short may change no query.
			let width = window.innerWidth;
			const onResize = () => {
				if (width === window.innerWidth) return;
				width = window.innerWidth;
				if (attached?.mode !== "phone" && matches(PHONE_QUERY)) refresh(false);
			};
			const onChange = () => {
				const keepTablet =
					(attached?.mode === "tablet-portrait" || attached?.mode === "tablet-landscape") &&
					(attached.input === "touch" || navigator.maxTouchPoints > 0) &&
					width === window.innerWidth &&
					document.activeElement?.matches("input, textarea, [contenteditable]:not([contenteditable=false])") ===
						true;
				refresh(keepTablet);
			};
			if (attached.mode !== null) window.addEventListener("resize", onResize);
			for (const list of lists) list.addEventListener("change", onChange);
			detach = () => {
				window.removeEventListener("resize", onResize);
				for (const list of lists) list.removeEventListener("change", onChange);
			};
		}
	}
	return () => {
		listeners.delete(listener);
		if (listeners.size > 0) return;
		detach?.();
		detach = null;
		attached = null;
	};
}

function snapshot(): Snapshot {
	return attached ?? compute();
}

/** The current mode, read now; null outside the web build. */
export function currentShellMode(): ShellMode | null {
	return snapshot().mode;
}

export function currentShellInput(): ShellInput | null {
	return snapshot().input;
}

/** Opening or navigating a model picker must not summon a software keyboard. */
export function pickerSearchUsesKeyboard(): boolean {
	const { mode, input } = snapshot();
	return mode !== "phone" && (input ? input === "mouse" : !matches(TOUCH_QUERY));
}

/**
 * Most panes a split view may hold: a docked tablet fits two (each ≥ 480 px); a desktop window has no cap of its own
 * (the owner's decision, 1 Dec 2026, as Orca's split tree): where a pane would have less than its 320 px the window
 * shows one pane and the switcher (`useSinglePane`).
 */
export function maxSplitPanes(): number {
	return currentShellMode() === "tablet-landscape" ? 2 : Number.POSITIVE_INFINITY;
}

/** The shell's mode, live; null in an Electron window (desktop layout). */
export function useShellMode(): ShellMode | null {
	const mode = useSyncExternalStore(subscribe, currentShellMode, () => null);
	useEffect(retainShell, []);
	return mode;
}

/** `touch` where the primary pointer is coarse; null outside the web build. */
export function useShellInput(): ShellInput | null {
	return useSyncExternalStore(subscribe, currentShellInput, () => null);
}

/**
 * Whether the window uses the compact chrome (the panel's short view names, stacked terminal panes, the Preview's
 * folded toolbar). In an Electron window this is narrower than 1000 px; in the web build it follows the mode. It no
 * longer decides how the panel is shown: the panel docks everywhere but on a phone (PanelContainer, side-widths.ts).
 */
export function useCompactShell(): boolean {
	return useSyncExternalStore(
		subscribe,
		() => snapshot().compact,
		() => false,
	);
}

/**
 * Whether the session list lives in a drawer: the phone and a narrow portrait tablet (shell-queries.ts
 * `TABLET_DRAWER_QUERY`). A portrait tablet from 800 px, from 860 px under a finger (the rail, both sides at their
 * touch minimums and the session's 320 px), docks it beside the sessions, so the page never waits behind a menu
 * button while there is room; a touch iPad Pro 11 in portrait (834 px) keeps the drawer.
 */
export function drawerModeNow(): boolean {
	return isDrawerMode(currentShellMode()) && !snapshot().listDocked;
}

/** `drawerModeNow`, live. */
export function useDrawerMode(): boolean {
	return useSyncExternalStore(subscribe, drawerModeNow, () => false);
}

export function applyShellAttributes(root: HTMLElement = document.documentElement): void {
	const { mode, input } = snapshot();
	if (mode === null || input === null) {
		delete root.dataset.shell;
		delete root.dataset.input;
		return;
	}
	if (root.dataset.shell !== mode) root.dataset.shell = mode;
	if (root.dataset.input !== input) root.dataset.input = input;
}

let retained = 0;
let stopAll: (() => void) | null = null;

/** Keep `html[data-shell|data-input]` current while something uses the shell mode; the last release clears them. */
function retainShell(): () => void {
	retained += 1;
	if (retained === 1 && shellActive()) {
		applyShellAttributes();
		const unsubscribe = subscribe(applyAttributes);
		const stops = [startKeyboardInset(), startLongPressMenu(), startBackLayers()];
		stopAll = () => {
			unsubscribe();
			for (const stop of stops) stop();
		};
	}
	return () => {
		retained -= 1;
		if (retained > 0) return;
		stopAll?.();
		stopAll = null;
		const root = document.documentElement;
		delete root.dataset.shell;
		delete root.dataset.input;
	};
}

function applyAttributes(): void {
	applyShellAttributes();
}

/** Tests: forget the cached dev flag and any attached listeners. */
export function resetShellModeForTests(): void {
	devParams = undefined;
	attached = null;
	if (listeners.size === 0) detach = null;
}
