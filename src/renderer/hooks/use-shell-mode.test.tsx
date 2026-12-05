import { parseHTML } from "linkedom";
import { act, type ReactElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import { bootShell } from "../../../scripts/boot-shell";
import { keyboardInset } from "../lib/keyboard-inset";
import { readStyles } from "../styles/stylesheet-test-source";
import {
	isDrawerMode,
	LIST_DRAWER_QUERY,
	PHONE_QUERY,
	sessionListInDrawer,
	shellModeFor,
	TABLET_DRAWER_QUERY,
	TABLET_PORTRAIT_QUERY,
	TOUCH_QUERY,
} from "./shell-queries";
import {
	applyShellAttributes,
	currentShellInput,
	currentShellMode,
	maxSplitPanes,
	resetShellModeForTests,
	useCompactShell,
	useDrawerMode,
	useShellMode,
} from "./use-shell-mode";

const { document, window } = parseHTML("<html><body></body></html>");
const globals = globalThis as Record<string, unknown>;
globals.document = document;
globals.window = window;
globals.IS_REACT_ACT_ENVIRONMENT = true;

/** matchMedia answering from a width, height and pointer, the way the three shell queries read them. */
function stubViewport(width: number, height: number, coarse: boolean): void {
	const answers: Record<string, boolean> = {
		[PHONE_QUERY]: width < 600 || (height < 500 && width > height),
		[TABLET_PORTRAIT_QUERY]: width < 1000,
		[TOUCH_QUERY]: coarse,
		[TABLET_DRAWER_QUERY]: width < 800 || (width < 860 && coarse),
	};
	Object.assign(window, {
		matchMedia: (query: string) => ({
			matches: answers[query] ?? false,
			addEventListener: () => {},
			removeEventListener: () => {},
		}),
		location: { search: "" },
	});
}

function setPlatform(platform: string | undefined): void {
	if (platform === undefined) delete document.documentElement.dataset.platform;
	else document.documentElement.dataset.platform = platform;
}

afterEach(() => {
	resetShellModeForTests();
	setPlatform(undefined);
	delete document.documentElement.dataset.shell;
	delete document.documentElement.dataset.input;
});

describe("shell mode breakpoints", () => {
	it("is phone under 600 px wide or in a short landscape window, tablet-portrait under 1000, else landscape", () => {
		expect(shellModeFor(true, true)).toBe("phone");
		expect(shellModeFor(false, true)).toBe("tablet-portrait");
		expect(shellModeFor(false, false)).toBe("tablet-landscape");
	});

	it.each([
		[393, 852, "phone"],
		[852, 393, "phone"],
		[834, 1194, "tablet-portrait"],
		[1194, 834, "tablet-landscape"],
	])("%i×%i is %s in the web build", (width, height, mode) => {
		setPlatform("web");
		stubViewport(width, height, true);
		expect(currentShellMode()).toBe(mode);
		expect(currentShellInput()).toBe("touch");
	});

	it("never activates in an Electron window, however narrow", () => {
		setPlatform("darwin");
		stubViewport(360, 640, true);
		expect(currentShellMode()).toBeNull();
		expect(currentShellInput()).toBeNull();
		applyShellAttributes();
		expect(document.documentElement.dataset.shell).toBeUndefined();
		expect(maxSplitPanes()).toBe(Number.POSITIVE_INFINITY);
	});

	it("reads a mouse as input mouse and a landscape tablet as two panes at most", () => {
		setPlatform("web");
		stubViewport(1194, 834, false);
		expect(currentShellInput()).toBe("mouse");
		expect(maxSplitPanes()).toBe(2);
	});

	it("keeps the sidebar in a drawer on a phone and a portrait tablet only", () => {
		expect(isDrawerMode("phone")).toBe(true);
		expect(isDrawerMode("tablet-portrait")).toBe(true);
		expect(isDrawerMode("tablet-landscape")).toBe(false);
		expect(isDrawerMode(null)).toBe(false);
	});
});

function DrawerProbe() {
	return <span data-drawer={String(useDrawerMode())} />;
}

describe("the session list's second pane", () => {
	it.each([
		[393, 852, true, true],
		[744, 1133, true, true],
		// A portrait iPad Pro 11 under a finger: rail, list 220, panel 280 and the session's 320 need 860 px.
		[834, 1194, true, true],
		[860, 1194, true, false],
		// The same 834 px under a mouse docks it (the touch minimum is the finger's).
		[834, 1194, false, false],
		[800, 1000, false, false],
		[799, 1000, false, true],
		[1194, 834, true, false],
	])("%i×%i (touch %s) keeps the list in a drawer: %s", async (width, height, coarse, drawer) => {
		setPlatform("web");
		stubViewport(width, height, coarse);
		const container = document.createElement("div");
		document.body.appendChild(container);
		const root = createRoot(container as unknown as Element);
		await act(async () => root.render(<DrawerProbe />));
		expect(container.querySelector("span")?.getAttribute("data-drawer")).toBe(String(drawer));
		await act(async () => root.unmount());
	});
});

/** A media query read as a browser reads it, for the few features the shell's queries use. */
function evaluate(query: string, width: number, height: number, coarse: boolean): boolean {
	return query.split(/,\s*/).some(part =>
		part.split(/\s+and\s+/).every(term => {
			const [feature, value] = term.replace(/[()]/g, "").split(/:\s*/);
			const px = Number.parseFloat(value ?? "");
			switch (feature) {
				case "max-width":
					return width <= px;
				case "min-width":
					return width >= px;
				case "max-height":
					return height <= px;
				case "orientation":
					return (value === "landscape") === width > height;
				case "pointer":
					return (value === "coarse") === coarse;
				default:
					throw new Error(`unread feature ${feature}`);
			}
		}),
	);
}

describe("LIST_DRAWER_QUERY", () => {
	it("is the boot shell's one query for the rule sessionListInDrawer asks query by query", () => {
		for (const width of [320, 390, 599, 600, 744, 799, 800, 834, 859, 860, 999, 1000, 1024, 1366])
			for (const height of [480, 499, 500, 834, 1194])
				for (const coarse of [false, true]) {
					const asked = sessionListInDrawer(query => evaluate(query, width, height, coarse));
					expect(evaluate(LIST_DRAWER_QUERY, width, height, coarse), `${width}×${height} touch ${coarse}`).toBe(
						asked,
					);
				}
		// The review's looks: 834×1194 under a finger, a 390 phone and a 1024×480 landscape phone keep a drawer.
		expect(evaluate(LIST_DRAWER_QUERY, 834, 1194, true)).toBe(true);
		expect(evaluate(LIST_DRAWER_QUERY, 390, 844, true)).toBe(true);
		expect(evaluate(LIST_DRAWER_QUERY, 1024, 480, true)).toBe(true);
		expect(evaluate(LIST_DRAWER_QUERY, 1280, 800, false)).toBe(false);
	});

	it("is what the web boot shell hides its rail and list by, and its list fits beside the session's 320 px", () => {
		const { style } = bootShell("web");
		expect(style).toContain(
			`@media ${LIST_DRAWER_QUERY}{.boot-shell .boot-sidebar,.boot-shell .boot-rail{display:none}}`,
		);
		// The list as the app fits it with the panel closed: 800 px with a saved 500 draws 440 beside the 40 px rail.
		expect(style).toContain("min(var(--boot-sidebar-w,280px),500px,calc(100vw - 360px))");
		expect(bootShell("desktop").style).toContain("calc(100vw - 360px)");
	});
});

describe("useShellMode", () => {
	let root: Root | undefined;

	async function mount(element: ReactElement): Promise<HTMLElement> {
		const container = document.createElement("div");
		document.body.appendChild(container);
		root = createRoot(container as unknown as Element);
		await act(async () => root?.render(element));
		return container as unknown as HTMLElement;
	}

	function Probe() {
		return <span data-mode={useShellMode() ?? "none"} />;
	}

	afterEach(async () => {
		await act(async () => root?.unmount());
		root = undefined;
	});

	it("mirrors the mode and input onto <html> while mounted, and clears them after", async () => {
		setPlatform("web");
		stubViewport(393, 852, true);
		const container = await mount(<Probe />);
		expect(container.querySelector("span")?.getAttribute("data-mode")).toBe("phone");
		expect(document.documentElement.dataset.shell).toBe("phone");
		expect(document.documentElement.dataset.input).toBe("touch");
		await act(async () => root?.unmount());
		root = undefined;
		expect(document.documentElement.dataset.shell).toBeUndefined();
	});

	it("leaves <html> alone in an Electron window", async () => {
		setPlatform("win32");
		stubViewport(500, 700, true);
		const container = await mount(<Probe />);
		expect(container.querySelector("span")?.getAttribute("data-mode")).toBe("none");
		expect(document.documentElement.dataset.shell).toBeUndefined();
	});
});

describe("useCompactShell", () => {
	it("re-renders when an Electron window is made narrower than 1000 px, and wider again", async () => {
		setPlatform("win32");
		let width = 1200;
		const changeListeners = new Set<() => void>();
		Object.assign(window, {
			matchMedia: (query: string) => ({
				get matches() {
					return query === TABLET_PORTRAIT_QUERY && width < 1000;
				},
				addEventListener: (_: string, listener: () => void) => changeListeners.add(listener),
				removeEventListener: (_: string, listener: () => void) => changeListeners.delete(listener),
			}),
			location: { search: "" },
		});
		const resize = async (next: number) => {
			width = next;
			await act(async () => {
				for (const listener of changeListeners) listener();
			});
		};
		function CompactProbe() {
			return <span data-compact={String(useCompactShell())} />;
		}
		const container = document.createElement("div");
		document.body.appendChild(container);
		const root = createRoot(container as unknown as Element);
		await act(async () => root.render(<CompactProbe />));
		const compact = () => container.querySelector("span")?.getAttribute("data-compact");
		expect(compact()).toBe("false");
		await resize(780);
		expect(compact()).toBe("true");
		await resize(1200);
		expect(compact()).toBe("false");
		await act(async () => root.unmount());
	});
});

describe("keyboard inset", () => {
	it("is the part of the layout viewport the visual viewport leaves uncovered, never negative", () => {
		expect(keyboardInset({ height: 500, offsetTop: 0, scale: 1 }, 852)).toBe(352);
		expect(keyboardInset({ height: 600, offsetTop: 40, scale: 1 }, 852)).toBe(212);
		expect(keyboardInset({ height: 852, offsetTop: 0, scale: 1 }, 852)).toBe(0);
		expect(keyboardInset({ height: 900, offsetTop: 0, scale: 1 }, 852)).toBe(0);
	});

	it("ignores a pinch zoom, which shrinks and pans the visual viewport with no keyboard", () => {
		// Zoomed 2× and panned to the middle: no keyboard covers anything.
		expect(keyboardInset({ height: 426, offsetTop: 200, scale: 2 }, 852)).toBe(0);
		// Zoomed 2× with a 300 px keyboard: the screen keeps 552 px, 276 CSS px of the zoomed page.
		expect(keyboardInset({ height: 276, offsetTop: 0, scale: 2 }, 852)).toBe(300);
	});

	it("keeps an action sheet inside the overlay the keyboard shortens", () => {
		// The overlay ends at the keyboard (`inset: … var(--kb-inset)`); a sheet sized to the whole
		// viewport ran under it.
		const css = readStyles("mobile", "work-board", "sidebar", "composer", "work-card");
		const sheet = /\n\.omp-action-sheet \{([^}]*)\}/.exec(css)?.[1] ?? "";
		expect(sheet).toMatch(/max-height:[^;]*var\(--kb-inset\)/);
	});
});
