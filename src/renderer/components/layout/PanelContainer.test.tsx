/**
 * Side panel (PanelContainer): Changes · Files · Logs · Queue · Tree · Jobs,
 * the same in an agent and a chat tab (a chat is a full agent outside any
 * project). Todo/plan/agents cards stay in the center dock. Docked width
 * starts at 280px unless the person has saved another width.
 * Same linkedom + react-dom harness as composer/ComposerModes.chip.test.tsx.
 */

import { readFileSync } from "node:fs";
import * as path from "node:path";
import { parseHTML } from "linkedom";
import { act, type ReactElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { splitForPlacement } from "../../../shared/split-layout";
import { resetShellModeForTests } from "../../hooks/use-shell-mode";
import { I18nProvider } from "../../lib/i18n";
import { rememberRead, resetLastReadForTest } from "../../lib/last-read";
import { MarkdownRenderer, preloadMarkdownPipeline } from "../../lib/markdown";
import { useSessionStore } from "../../stores/session";
import { useTabsStore } from "../../stores/tabs";
import { migrateDefaultPanelTab, PANEL_TABS, useUiStore } from "../../stores/ui";
import { flushTimeout as flush } from "../../test-support/clock";
import { createDomRoot, mountWithI18n } from "../../test-support/dom-fixture";
import { usePanelClosedEnteringSheet } from "./AppShell";
import { resetPanelDockForTests } from "./DockedPanel";
import { PanelContainer, preloadPanelViews } from "./PanelContainer";
import { loadSidebar } from "./sidebar-chunk";
import { useChosenWidths } from "./use-side-widths";

/** The docked column's code held back, as on a drawer page whose list chunk has not come yet. */
const dock = vi.hoisted(() => ({ held: false }));
vi.mock("./sidebar-chunk", async importOriginal => {
	const real = await importOriginal<typeof import("./sidebar-chunk")>();
	return {
		...real,
		useDockedPanel: () => {
			const Dock = real.useDockedPanel();
			return dock.held ? null : Dock;
		},
	};
});

// The views are a lazy chunk (PanelViews.tsx); the desktop has it before a panel mounts, and so do these tests.
// The views and the docked column (the session list's chunk) are loaded before a panel mounts, as on the desktop.
beforeAll(() => Promise.all([preloadPanelViews(), loadSidebar(), preloadMarkdownPipeline()]));

const { document, window, Event, HTMLElement, Node } = parseHTML("<html><body></body></html>");
Object.defineProperties(window, {
	innerWidth: { configurable: true, value: 1440 },
	innerHeight: { configurable: true, value: 900 },
});

// Width queries answer from `innerWidth`, as a window's do (hooks/shell-queries.ts: the old sheet rule read
// `(max-width: 999px)`), so a case at 999 px meets the same media answer a 999 px window gets.
Object.defineProperty(window, "matchMedia", {
	configurable: true,
	value: (query: string) => {
		const width = (window as unknown as { innerWidth: number }).innerWidth;
		// A query list matches when one of its queries does; a mouse window of any height answers each.
		const matches = query.split(",").some(part => {
			const max = /max-width:\s*(\d+)px/.exec(part);
			const min = /min-width:\s*(\d+)px/.exec(part);
			return (
				(max === null || width <= Number(max[1])) &&
				(min === null || width >= Number(min[1])) &&
				!/pointer|height/.test(part)
			);
		});
		return { matches, media: query, addEventListener: () => {}, removeEventListener: () => {} };
	},
});

const globals = globalThis as Record<string, unknown>;
globals.document = document;
globals.window = window;
globals.Event = Event;
globals.HTMLElement = HTMLElement;
globals.Node = Node;
globals.IS_REACT_ACT_ENVIRONMENT = true;
globals.requestAnimationFrame = (callback: () => void) => setTimeout(callback, 0);
const ompWindow = window as unknown as { omp?: unknown };
const initialOmp = ompWindow.omp;

let container: HTMLElement;
let root: Root;

function mount(element: ReactElement): Promise<void> {
	({ root, container } = createDomRoot(document, createRoot));
	return mountWithI18n(root, element);
}

afterEach(async () => {
	if (root) {
		await act(async () => {
			root.unmount();
		});
	}
	container?.remove();
	resetLastReadForTest();
	useSessionStore.getState().reset();
	useTabsStore.getState().reset();
	useUiStore.setState({
		panelTab: "files",
		panelVisible: true,
		sidebarVisible: true,
		filePreviewPath: null,
		filePreviewExpanded: false,
		terminalExpanded: false,
	});
	useChosenWidths.setState({ list: 280, panel: null, panelDocked: false });
	if (initialOmp === undefined) delete ompWindow.omp;
	else ompWindow.omp = initialOmp;
	Object.defineProperty(window, "innerWidth", { configurable: true, value: 1440 });
});

function seedActiveTab(kind: "agent" | "chat"): void {
	useTabsStore.setState({
		tabs: [{ id: "t0", cwd: "/work", status: "ready", kind, unreadDone: false }],
		activeTabId: "t0",
		bundles: new Map(),
	});
}

function dispatchPointer(element: Element, type: string, clientX: number): void {
	const event = new Event(type, { bubbles: true, cancelable: true });
	Object.defineProperties(event, {
		clientX: { value: clientX },
		pointerId: { value: 1 },
	});
	element.dispatchEvent(event);
}

/** Renders nothing; holds AppShell's rule for the panel when the layout becomes the phone's sheet. */
function SheetEntryProbe({ sheet }: { sheet: boolean }) {
	usePanelClosedEnteringSheet(sheet);
	return null;
}

function FileLinkHarness({ content = "[report](docs/report.md)" }: { content?: string }) {
	const panelVisible = useUiStore(s => s.panelVisible);
	return (
		<>
			<MarkdownRenderer content={content} />
			{panelVisible && <PanelContainer />}
		</>
	);
}

describe("PanelContainer", () => {
	it("names its view with a heading, so a view's h3 sections never follow the session's h1 straight away", async () => {
		seedActiveTab("agent");
		useUiStore.setState({ panelTab: "work", panelVisible: true });
		await mount(<PanelContainer />);
		const headings = [...document.querySelectorAll("aside.omp-inspector :is(h1, h2, h3)")];
		expect(headings[0]?.tagName).toBe("H2");
		expect(headings[0]?.textContent).toBe("Work");
	});

	it("stands without its slide in the boot shell's column, and slides in when opened later", async () => {
		seedActiveTab("agent");
		useUiStore.setState({ panelTab: "work", panelVisible: true });
		await mount(<PanelContainer sinceLaunch />);
		expect(document.querySelector("aside.omp-inspector")?.hasAttribute("data-since-launch")).toBe(true);
		await act(async () =>
			root.render(
				<I18nProvider>
					<PanelContainer />
				</I18nProvider>,
			),
		);
		expect(document.querySelector("aside.omp-inspector")?.hasAttribute("data-since-launch")).toBe(false);
		const css = readFileSync(path.resolve("src/renderer/styles/global.css"), "utf8");
		const slide = css.search(/\n\.omp-inspector \{[^}]*animation: omp-slide-in-right/);
		const still = css.search(/\n\.omp-inspector\[data-since-launch\] \{\s*animation: none;/);
		expect(slide).toBeGreaterThan(-1);
		expect(still).toBeGreaterThan(slide);
	});

	for (const kind of ["agent", "chat"] as const) {
		it(`shows five views, Work first, and no View options list in an ${kind} tab, labelled as one region`, async () => {
			seedActiveTab(kind);
			useUiStore.setState({ panelTab: "files", panelVisible: true });
			await mount(<PanelContainer />);
			// The five views and the close button; nothing more in the header.
			const buttons = document.querySelector(".omp-panel-topbar")?.querySelectorAll("button");
			expect(buttons).toHaveLength(6);
			expect(buttons?.[0]?.getAttribute("data-inspector-tab")).toBe("work");
			expect(document.querySelector('button[aria-label="View options"]')).toBeNull();
			expect(document.querySelector(".omp-panel-topbar")?.querySelector('[aria-label="Refresh"]')).toBeNull();
			expect(document.querySelector("[data-panel-actions]")).not.toBeNull();
			for (const label of ["Work", "Explorer", "Agents", "Source Control", "Checks"]) {
				const button = document.querySelector(`button[aria-label="${label}"]`);
				expect(button).not.toBeNull();
				expect(button?.getAttribute("aria-pressed")).toBe(String(label === "Explorer"));
			}
			expect(document.querySelector("aside")?.getAttribute("aria-label")).toBe("Side panel");
			expect(document.querySelector('button[aria-label="Close side panel"]')).not.toBeNull();
		});
	}

	it("opens Jobs and the session tree as sheets and the panel's views in the panel", async () => {
		seedActiveTab("agent");
		useUiStore.setState({ panelVisible: false, viewSheet: null });
		useUiStore.getState().openJobs();
		expect(useUiStore.getState().viewSheet?.view).toBe("jobs");
		useUiStore.getState().openSessionTree();
		expect(useUiStore.getState().viewSheet?.view).toBe("tree");
		expect(useUiStore.getState().panelVisible).toBe(false);
		useUiStore.getState().closeViewSheet();
		useUiStore.getState().openPreview("http://localhost:3000");
		expect(useUiStore.getState()).toMatchObject({
			panelTab: "preview",
			panelVisible: true,
			previewUrl: "http://localhost:3000",
			viewSheet: null,
		});
	});

	it("keeps legacy default views and accepts every current view", () => {
		for (const view of PANEL_TABS) expect(migrateDefaultPanelTab(view)).toBe(view);
		expect(migrateDefaultPanelTab("retired")).toBe("diff");
		expect(migrateDefaultPanelTab(null)).toBe("diff");
	});

	it("leaves the extra room to the chat when opening a fresh inspector on a wide window", async () => {
		Object.defineProperty(window, "innerWidth", { configurable: true, value: 2400 });
		seedActiveTab("agent");
		await mount(<PanelContainer />);

		expect((document.querySelector("aside") as HTMLElement | null)?.style.width).toBe("280px");
	});

	it("opens at the width it last had, before the pref's read answers", async () => {
		// A pref read that never answers: the first frame is the width the last read gave, not the default's.
		ompWindow.omp = { prefs: { get: () => new Promise(() => {}) } };
		rememberRead(undefined, "panel-width", 412, false);
		seedActiveTab("agent");
		await mount(<PanelContainer />);

		expect((document.querySelector("aside") as HTMLElement | null)?.style.width).toBe("412px");
	});

	it("keeps a keyboard resize made before a stale saved width arrives", async () => {
		const pending = Promise.withResolvers<number>();
		const set = vi.fn(async () => {});
		ompWindow.omp = { prefs: { get: () => pending.promise, set } };
		seedActiveTab("agent");
		await mount(<PanelContainer />);
		const key = new Event("keydown", { bubbles: true, cancelable: true });
		Object.defineProperty(key, "key", { value: "ArrowLeft" });
		await act(async () => {
			document.querySelector('[role="separator"]')?.dispatchEvent(key);
		});
		await act(async () => pending.resolve(280));
		expect(set).toHaveBeenCalledWith("gui.panelWidth", 304);
		expect((document.querySelector("aside") as HTMLElement).style.width).toBe("304px");
	});

	it("resizes from the window edge in both directions without snapping closed", async () => {
		Object.defineProperty(window, "innerWidth", { configurable: true, value: 1440 });
		seedActiveTab("agent");
		await mount(<PanelContainer />);

		const aside = document.querySelector("aside") as HTMLElement;
		const separator = document.querySelector('[role="separator"]') as HTMLElement & {
			setPointerCapture: (pointerId: number) => void;
		};
		separator.setPointerCapture = vi.fn();

		await act(async () => {
			dispatchPointer(separator, "pointerdown", 1037);
			dispatchPointer(separator, "pointermove", 900);
		});
		expect(aside.style.width).toBe("540px");

		await act(async () => {
			dispatchPointer(separator, "pointermove", 1000);
			dispatchPointer(separator, "pointerup", 1000);
		});
		expect(aside.style.width).toBe("440px");
		expect(useUiStore.getState().panelVisible).toBe(true);
	});

	it("widens for an expanded file viewer and restores the dragged width", async () => {
		Object.defineProperty(window, "innerWidth", { configurable: true, value: 1440 });
		seedActiveTab("agent");
		ompWindow.omp = {
			fs: {
				list: vi.fn(async () => ({ ok: true, entries: [], truncated: false })),
				onChanged: () => () => {},
				read: vi.fn(async () => ({ ok: true, content: "x", truncated: false, binary: false, size: 1 })),
			},
		};
		useUiStore.setState({ panelTab: "files", panelVisible: true, filePreviewPath: "src/a.ts" });
		await mount(<PanelContainer />);
		const aside = document.querySelector("aside") as HTMLElement;
		expect(aside.style.width).toBe("280px");

		const expand = document.querySelector('button[aria-label="Expand panel"]') as HTMLElement;
		await act(async () => {
			expand.dispatchEvent(new Event("click", { bubbles: true }));
		});
		// 55% of the window, never past the 56px the transcript keeps.
		expect(aside.style.width).toBe("792px");
		expect(aside.getAttribute("data-expanded")).toBe("true");

		await act(async () => {
			useUiStore.getState().closeFilePreview();
		});
		expect(aside.style.width).toBe("280px");
		expect(useUiStore.getState().filePreviewExpanded).toBe(false);
	});

	describe("as the window narrows (Orca's right sidebar: docked, never over the sessions)", () => {
		const resizeTo = async (width: number) => {
			Object.defineProperty(window, "innerWidth", { configurable: true, value: width });
			await act(async () => {
				window.dispatchEvent(new Event("resize"));
			});
		};
		const aside = () => document.querySelector("aside") as HTMLElement | null;
		// The panel's own room first: no list docked beside it (the combined case is the last one). The 40 px rail stands
		// wherever the list docks, shown or hidden (side-widths.ts `leftFixed`), so the sessions' room is W − 40 − 320.
		beforeEach(() => useUiStore.setState({ sidebarVisible: false }));

		for (const width of [999, 800])
			it(`stays docked beside the sessions at ${width} px: no sheet, no scrim, no dialog`, async () => {
				Object.defineProperty(window, "innerWidth", { configurable: true, value: width });
				seedActiveTab("agent");
				await mount(<PanelContainer />);
				expect(aside()?.getAttribute("data-docked")).toBe("docked");
				expect(aside()?.style.width).toBe("280px");
				expect(document.querySelector("[data-sheet-panel]")).toBeNull();
				expect(document.querySelector('[role="dialog"]')).toBeNull();
			});

		it("docks in the window's flow over a split too, never floating over its panes", async () => {
			seedActiveTab("agent");
			useTabsStore.setState({ split: splitForPlacement("t0", "t1", "right") });
			await mount(<PanelContainer />);
			expect(aside()?.getAttribute("data-docked")).toBe("docked");
			expect(aside()?.className).not.toContain("absolute");
			expect(aside()?.className).toContain("shrink-0");
		});

		it("gives up its own width across the threshold and takes it back on the way out, saving neither", async () => {
			const set = vi.fn(async () => {});
			ompWindow.omp = { prefs: { get: async () => 600, set } };
			seedActiveTab("agent");
			await mount(<PanelContainer />);
			expect(aside()?.style.width).toBe("600px");
			// 960 = 600 + the rail's 40 + the sessions' 320: the last width that draws it whole.
			await resizeTo(960);
			expect(aside()?.style.width).toBe("600px");
			await resizeTo(959);
			expect(aside()?.style.width).toBe("599px");
			await resizeTo(800);
			expect(aside()?.style.width).toBe("440px");
			expect(aside()?.querySelector('[role="separator"]')?.getAttribute("aria-valuemax")).toBe("440");
			await resizeTo(1440);
			expect(aside()?.style.width).toBe("600px");
			expect(set).not.toHaveBeenCalled();
		});

		it("saves a drag in a narrow window as drawn, inside the room the sessions keep", async () => {
			const set = vi.fn(async () => {});
			ompWindow.omp = { prefs: { get: () => new Promise(() => {}), set } };
			Object.defineProperty(window, "innerWidth", { configurable: true, value: 800 });
			seedActiveTab("agent");
			await mount(<PanelContainer />);
			const separator = document.querySelector('[role="separator"]') as HTMLElement & {
				setPointerCapture: (pointerId: number) => void;
			};
			separator.setPointerCapture = vi.fn();
			await act(async () => {
				dispatchPointer(separator, "pointerdown", 520);
				dispatchPointer(separator, "pointermove", 100);
				dispatchPointer(separator, "pointerup", 100);
			});
			expect(aside()?.style.width).toBe("440px");
			expect(set).toHaveBeenCalledWith("gui.panelWidth", 440);
		});

		it("closes from its own toggle only: Escape and a press beside it leave it open", async () => {
			seedActiveTab("agent");
			useUiStore.setState({ panelVisible: true });
			await mount(<FileLinkHarness />);
			const escapeKey = new Event("keydown", { bubbles: true, cancelable: true });
			Object.defineProperty(escapeKey, "key", { value: "Escape" });
			await act(async () => {
				document.body.dispatchEvent(escapeKey);
				document.body.dispatchEvent(new Event("pointerdown", { bubbles: true }));
			});
			expect(useUiStore.getState().panelVisible).toBe(true);
			await act(async () => {
				document.querySelector("[data-panel-close]")?.dispatchEvent(new Event("click", { bubbles: true }));
			});
			expect(useUiStore.getState().panelVisible).toBe(false);
		});

		it("shares the window with a docked list: End stops where the sessions keep 320 px beside the list as drawn", async () => {
			const set = vi.fn(async () => {});
			ompWindow.omp = { prefs: { get: () => new Promise(() => {}), set } };
			// The review's case at 800 px: the list's End chose 500, the panel's End is pressed next.
			useUiStore.setState({ sidebarVisible: true });
			useChosenWidths.setState({ list: 500 });
			Object.defineProperty(window, "innerWidth", { configurable: true, value: 800 });
			seedActiveTab("agent");
			await mount(<PanelContainer />);
			const separator = document.querySelector('[role="separator"]') as HTMLElement;
			// 800 − 40 − 320 leaves 440 for both sides: the panel gives way to 220 first, the list to 220.
			expect(aside()?.style.width).toBe("220px");
			expect(separator.getAttribute("aria-valuemax")).toBe("220");
			const end = new Event("keydown", { bubbles: true, cancelable: true });
			Object.defineProperty(end, "key", { value: "End" });
			await act(async () => {
				separator.dispatchEvent(end);
			});
			// Already at its limit, End changes nothing: no narrower panel, no save over the choice.
			expect(aside()?.style.width).toBe("220px");
			expect(set).not.toHaveBeenCalledWith("gui.panelWidth", expect.anything());
			// Both choices are kept: wider again, the panel's 280 comes back.
			await resizeTo(1440);
			expect(aside()?.style.width).toBe("280px");
			expect(separator.getAttribute("aria-valuemax")).toBe("580");
		});

		it("names the width it draws while a viewer is expanded, and a key on the divider starts from it", async () => {
			Object.defineProperty(window, "innerWidth", { configurable: true, value: 800 });
			seedActiveTab("agent");
			ompWindow.omp = {
				fs: {
					list: vi.fn(async () => ({ ok: true, entries: [], truncated: false })),
					onChanged: () => () => {},
					read: vi.fn(async () => ({ ok: true, content: "x", truncated: false, binary: false, size: 1 })),
				},
			};
			useUiStore.setState({
				panelTab: "files",
				panelVisible: true,
				filePreviewPath: "src/a.ts",
				filePreviewExpanded: true,
			});
			await mount(<PanelContainer />);
			const separator = document.querySelector('[role="separator"]') as HTMLElement;
			// 55 % of 800 is 440, the whole room beside the rail and the sessions: drawn and announced alike.
			expect(aside()?.style.width).toBe("440px");
			expect(separator.getAttribute("aria-valuenow")).toBe("440");
			// Restore stays reachable in a narrow window.
			expect(document.querySelector('button[aria-label="Restore panel width"]')).not.toBeNull();
			const narrower = new Event("keydown", { bubbles: true, cancelable: true });
			Object.defineProperty(narrower, "key", { value: "ArrowRight" });
			await act(async () => {
				separator.dispatchEvent(narrower);
			});
			expect(useUiStore.getState().filePreviewExpanded).toBe(false);
			expect(aside()?.style.width).toBe("416px");
			expect(separator.getAttribute("aria-valuenow")).toBe("416");
		});

		it("gives the focus back to the panel's toggle when it closes with the focus inside", async () => {
			seedActiveTab("agent");
			const toggle = document.createElement("button");
			toggle.setAttribute("data-tour", "panel");
			// A toggle on screen (linkedom lays nothing out), whose focus the test watches.
			Object.defineProperty(toggle, "getClientRects", { value: () => [{}] });
			const focusToggle = vi.fn();
			Object.defineProperty(toggle, "focus", { value: focusToggle });
			document.body.appendChild(toggle as never);
			await mount(<PanelContainer />);
			// linkedom tracks no focus: the panel's own close button holds it, as after a press of Enter on it.
			const close = document.querySelector("[data-panel-close]");
			Object.defineProperty(document, "activeElement", { configurable: true, get: () => close });
			await act(async () => {
				root.render(
					<I18nProvider>
						<PanelContainer closing />
					</I18nProvider>,
				);
			});
			expect(focusToggle).toHaveBeenCalled();
			Reflect.deleteProperty(document, "activeElement");
			toggle.remove();
		});

		it("draws its first frame fitted, before the divider's chunk is here (the review's 800 px, 840 px case)", async () => {
			// The divider's chunk held back: the column alone, as on a web page whose views' chunk is late.
			resetPanelDockForTests();
			useUiStore.setState({ sidebarVisible: true });
			// The panel's last read is 840 (the person's widest, in a wide window), the list's 500.
			rememberRead(undefined, "panel-width", 840, false);
			useChosenWidths.setState({ list: 500 });
			Object.defineProperty(window, "innerWidth", { configurable: true, value: 800 });
			seedActiveTab("agent");
			await mount(<PanelContainer />);
			// 800 − 320 leaves 480 beside the sessions: the panel 220, the list 260 (its fit is side-widths.test.ts's).
			expect(aside()?.style.width).toBe("220px");
			await preloadPanelViews();
		});

		it("draws its column and header in the tap's frame while the list's chunk is still coming (a drawer tablet)", async () => {
			// A paired web page in a drawer layout (a portrait tablet under 800 px, no rail): the column's code rides in the
			// list's chunk, which such a page loads late. Hold it back.
			document.documentElement.dataset.platform = "web";
			resetShellModeForTests();
			rememberRead(undefined, "panel-width", 400, false);
			dock.held = true;
			try {
				Object.defineProperty(window, "innerWidth", { configurable: true, value: 750 });
				useUiStore.setState({ sidebarVisible: false, panelVisible: true });
				seedActiveTab("agent");
				await mount(<PanelContainer />);
				const pending = document.querySelector("aside[data-dock-pending]") as HTMLElement | null;
				// Its last width (400) beside the session's 320 px, as CSS that follows the window as it is resized
				// (e2e/panel-first-frame-captures.e2e.ts measures it narrowing with the window).
				expect(pending?.getAttribute("style")).toContain("max(220px, min(400px, calc(100vw - 320px)))");
				expect(pending?.querySelector(".omp-panel-topbar [data-panel-close]")).not.toBeNull();
			} finally {
				dock.held = false;
				delete document.documentElement.dataset.platform;
				resetShellModeForTests();
			}
		});

		it("keeps the same column, header and focus when the list's chunk lands under an open panel", async () => {
			// A drawer web page: no rail beside the column, which then keeps the width it was tapped at.
			document.documentElement.dataset.platform = "web";
			resetShellModeForTests();
			rememberRead(undefined, "panel-width", 400, false);
			dock.held = true;
			Object.defineProperty(window, "innerWidth", { configurable: true, value: 750 });
			useUiStore.setState({ sidebarVisible: false, panelVisible: true });
			seedActiveTab("agent");
			await mount(<PanelContainer />);
			const column = document.querySelector("aside.omp-inspector");
			const close = document.querySelector("[data-panel-close]");
			dock.held = false;
			// The chunk lands: the next render reads it, and the rule joins the column it finds.
			await act(async () => {
				root.render(
					<I18nProvider>
						<PanelContainer />
					</I18nProvider>,
				);
			});
			expect(document.querySelector("aside[data-dock-pending]")).toBeNull();
			// One element from the tap to now: a focused button or an unsaved edit in it stays where it was.
			expect(document.querySelector("aside.omp-inspector")).toBe(column);
			expect(document.querySelector("[data-panel-close]")).toBe(close);
			expect(aside()?.style.width).toBe("400px");
			delete document.documentElement.dataset.platform;
			resetShellModeForTests();
		});

		it("gives the focus back when it closes with no exit before the list's chunk is here (reduced motion)", async () => {
			dock.held = true;
			try {
				Object.defineProperty(window, "innerWidth", { configurable: true, value: 750 });
				seedActiveTab("agent");
				const toggle = document.createElement("button");
				toggle.setAttribute("data-tour", "panel");
				Object.defineProperty(toggle, "getClientRects", { value: () => [{}] });
				const focusToggle = vi.fn();
				Object.defineProperty(toggle, "focus", { value: focusToggle });
				document.body.appendChild(toggle as never);
				await mount(<PanelContainer />);
				expect(document.querySelector("aside[data-dock-pending]")).not.toBeNull();
				const close = document.querySelector("[data-panel-close]");
				Object.defineProperty(document, "activeElement", { configurable: true, get: () => close });
				await act(async () => root.unmount());
				expect(focusToggle).toHaveBeenCalled();
				Reflect.deleteProperty(document, "activeElement");
				toggle.remove();
				root = createRoot(container);
			} finally {
				dock.held = false;
			}
		});

		it("widening at an expanded viewer's width never narrows the panel (2000 px, a terminal expanded)", async () => {
			Object.defineProperty(window, "innerWidth", { configurable: true, value: 2000 });
			useUiStore.setState({ panelTab: "terminal", panelVisible: true, terminalExpanded: true });
			seedActiveTab("agent");
			await mount(<PanelContainer />);
			const separator = document.querySelector('[role="separator"]') as HTMLElement;
			expect(aside()?.style.width).toBe("1100px");
			for (const key of ["ArrowLeft", "End"]) {
				const event = new Event("keydown", { bubbles: true, cancelable: true });
				Object.defineProperty(event, "key", { value: key });
				await act(async () => {
					separator.dispatchEvent(event);
				});
				expect(aside()?.style.width, key).toBe("1100px");
				expect(useUiStore.getState().terminalExpanded, key).toBe(true);
			}
			// Narrowing leaves the expanded width for the widest a chosen width may be.
			const narrower = new Event("keydown", { bubbles: true, cancelable: true });
			Object.defineProperty(narrower, "key", { value: "ArrowRight" });
			await act(async () => {
				separator.dispatchEvent(narrower);
			});
			expect(useUiStore.getState().terminalExpanded).toBe(false);
			expect(aside()?.style.width).toBe("840px");
		});

		it("tells the list it stands through its exit, so the list never takes the room it still holds", async () => {
			useUiStore.setState({ sidebarVisible: true, panelVisible: true });
			seedActiveTab("agent");
			await mount(<PanelContainer />);
			expect(useChosenWidths.getState().panelDocked).toBe(true);
			await act(async () => {
				root.render(
					<I18nProvider>
						<PanelContainer closing />
					</I18nProvider>,
				);
			});
			// Closing (sliding out): still counted.
			expect(useChosenWidths.getState().panelDocked).toBe(true);
			await act(async () => root.unmount());
			expect(useChosenWidths.getState().panelDocked).toBe(false);
			root = createRoot(container);
		});

		it("gives the focus back when it is removed with no exit (reduced motion)", async () => {
			seedActiveTab("agent");
			const toggle = document.createElement("button");
			toggle.setAttribute("data-tour", "panel");
			Object.defineProperty(toggle, "getClientRects", { value: () => [{}] });
			const focusToggle = vi.fn();
			Object.defineProperty(toggle, "focus", { value: focusToggle });
			document.body.appendChild(toggle as never);
			await mount(<PanelContainer />);
			const close = document.querySelector("[data-panel-close]");
			Object.defineProperty(document, "activeElement", { configurable: true, get: () => close });
			// No closing phase: the panel goes in one commit.
			await act(async () => root.unmount());
			expect(focusToggle).toHaveBeenCalled();
			Reflect.deleteProperty(document, "activeElement");
			toggle.remove();
			root = createRoot(container);
		});

		it("closes when the layout becomes the phone's sheet, and stays open through every wider layout", async () => {
			useUiStore.setState({ panelVisible: true });
			await mount(<SheetEntryProbe sheet={false} />);
			expect(useUiStore.getState().panelVisible).toBe(true);
			await act(async () => {
				root.render(
					<I18nProvider>
						<SheetEntryProbe sheet />
					</I18nProvider>,
				);
			});
			expect(useUiStore.getState().panelVisible).toBe(false);
		});
	});

	it("opens a local markdown link inside the Files drawer", async () => {
		seedActiveTab("agent");
		useUiStore.setState({ panelVisible: false, filePreviewPath: null });
		const read = vi.fn(async () => ({
			ok: true,
			content: "# Preview heading\n\nRendered body.",
			truncated: false,
			binary: false,
			size: 34,
		}));
		ompWindow.omp = {
			fs: {
				list: vi.fn(async () => ({ ok: true, entries: [], truncated: false })),
				onChanged: () => () => {},
				read,
			},
			system: {
				openExternal: vi.fn(async () => {}),
				openPath: vi.fn(async () => ({ ok: true })),
			},
		};
		await mount(<FileLinkHarness />);

		await act(async () => {
			document.querySelector("a")?.dispatchEvent(new Event("click", { bubbles: true, cancelable: true }));
		});
		await flush();

		expect(useUiStore.getState()).toMatchObject({
			panelVisible: true,
			panelTab: "files",
			filePreviewPath: "docs/report.md",
		});
		expect(read).toHaveBeenCalledWith("docs/report.md", 200_000);
		expect(document.querySelector("aside h1")?.textContent).toBe("Preview heading");
		expect(document.querySelector('[role="dialog"]')).toBeNull();
	});

	it.each([
		["file:///tmp/my%20query.sql", "/tmp/my query.sql", null],
		["file:///C:/My%20Files/%ED%95%9C.sql#L10-L20", "C:/My Files/한.sql", 10],
	] as const)("opens %s in the file viewer", async (href, path, line) => {
		seedActiveTab("agent");
		useUiStore.setState({ panelVisible: false, filePreviewPath: null });
		const read = vi.fn(async () => ({
			ok: true,
			content: "SELECT 1;",
			truncated: false,
			binary: false,
			size: 9,
		}));
		ompWindow.omp = {
			fs: {
				list: vi.fn(async () => ({ ok: true, entries: [], truncated: false })),
				onChanged: () => () => {},
				read,
			},
			system: {
				openExternal: vi.fn(async () => {}),
				openPath: vi.fn(async () => ({ ok: true })),
			},
		};
		await mount(<FileLinkHarness content={`[sql](${href})`} />);

		await act(async () => {
			document.querySelector("a")?.dispatchEvent(new Event("click", { bubbles: true, cancelable: true }));
		});
		await flush();

		expect(read).toHaveBeenCalledWith(path, 200_000);
		expect(useUiStore.getState()).toMatchObject({ filePreviewPath: path, filePreviewLine: line });
		expect(document.querySelector("aside pre")?.textContent).toContain("SELECT 1;");
	});
});
