/**
 * The Preview laid out as a split pane (split-panes.tsx `ViewPane`): its native view shows while the pane is drawn,
 * whatever the side panel shows, and hides off the session page or while the pane's host is kept off screen. It read
 * the side panel's state alone, so a pane opened with the panel shut or on another view stayed hidden for good.
 */
import { parseHTML } from "linkedom";
import { act, type ReactNode } from "react";
import type { Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
	PREVIEW_BROWSER_DOWNLOAD,
	PREVIEW_BROWSER_MISSING,
	type PreviewRequest,
	type PreviewState,
} from "../../../shared/preview";

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
class FakeObserver {
	observe(): void {}
	disconnect(): void {}
}
Object.assign(globalThis as Record<string, unknown>, {
	document,
	window,
	Event,
	HTMLElement,
	Element,
	Node,
	ResizeObserver: FakeObserver,
	MutationObserver: FakeObserver,
	// The layout is sent from an animation frame: run it at once.
	requestAnimationFrame: (callback: () => void) => {
		callback();
		return 1;
	},
	cancelAnimationFrame: () => {},
	IS_REACT_ACT_ENVIRONMENT: true,
});
Object.assign(HTMLElement.prototype, {
	getBoundingClientRect: () => ({ x: 400, y: 40, width: 600, height: 500 }),
	getClientRects: () => [],
});

const { createRoot } = await import("react-dom/client");
const { I18nProvider } = await import("../../lib/i18n");
const { useUiStore } = await import("../../stores/ui");
const { PreviewPanel } = await import("./PreviewPanel");
const { ViewPaneShown } = await import("./view-pane-shown");

/**
 * `window.omp` for the panel's other readers (ports, devices, SSH forwards, history): a subscription answers with its
 * cleanup, any other call never settles, so nothing but the Preview's own calls takes part.
 */
function quietApi(given: Record<string, unknown>): unknown {
	const area = (own: Record<string, unknown> = {}) =>
		new Proxy(own, {
			get: (target, name) =>
				name in target
					? target[name as string]
					: typeof name === "string" && /^on[A-Z]/.test(name)
						? () => () => {}
						: () => new Promise(() => {}),
		});
	return new Proxy(given, {
		get: (target, name) => area((target[name as string] as Record<string, unknown> | undefined) ?? {}),
	});
}

let root: Root | null = null;
let sent: PreviewRequest[] = [];
let pushState: ((state: Partial<PreviewState>) => void) | null = null;
/** What the shell answers every command with while set (this computer has no browser Preview can run). */
let refusal: string | null = null;
let opened: string[] = [];
let hostPort = vi.fn(async (_tab: string, port: number) => `http://localhost:${port}/`);

beforeEach(() => {
	sent = [];
	refusal = null;
	opened = [];
	const preview = {
		hostPort: (tab: string, port: number) => hostPort(tab, port),
		command: vi.fn(async (request: PreviewRequest) => {
			sent.push(request);
			if (refusal) throw new Error(refusal);
		}),
		onState: vi.fn((callback: (state: Partial<PreviewState>) => void) => {
			pushState = callback;
			return () => {
				pushState = null;
			};
		}),
	};
	const system = {
		openExternal: vi.fn(async (url: string) => {
			opened.push(url);
		}),
	};
	(window as unknown as { omp: unknown }).omp = quietApi({ preview, system });
	useUiStore.setState({ panelVisible: false, panelTab: "diff", destination: "session", previewUrl: null });
	const container = document.createElement("div");
	document.body.appendChild(container);
	root = createRoot(container as unknown as globalThis.HTMLElement);
});

afterEach(async () => {
	await act(async () => root?.unmount());
	root = null;
	useUiStore.setState({ panelVisible: false, panelTab: "files", destination: "session" });
});

async function render(node: ReactNode) {
	await act(async () => root?.render(<I18nProvider>{node}</I18nProvider>));
}

const lastLayout = () => sent.filter(request => request.action === "layout").at(-1);

describe("the Preview as a split pane", () => {
	it("shows its page while the pane is drawn, the side panel shut or on another view", async () => {
		await render(
			<ViewPaneShown.Provider value>
				<PreviewPanel />
			</ViewPaneShown.Provider>,
		);
		await act(async () => pushState?.({ url: "http://localhost:3000/", loading: false }));
		expect(lastLayout()).toMatchObject({ action: "layout", visible: true });
		// Off the session page (Settings, the work board): hidden.
		await act(async () => useUiStore.setState({ destination: "settings" }));
		expect(lastLayout()).toMatchObject({ action: "layout", visible: false });
	});

	it("opens a paired host tab's localhost through this computer's stand-in for it", async () => {
		const { useTabsStore } = await import("../../stores/tabs");
		hostPort = vi.fn(async () => "http://localhost:61001/");
		useTabsStore.setState({
			tabs: [{ id: "far", cwd: "/p", status: "ready", kind: "agent", unreadDone: false, device: "studio" }],
			activeTabId: "far",
		});
		useUiStore.setState({ previewUrl: "http://localhost:5173/app" });
		await render(
			<ViewPaneShown.Provider value>
				<PreviewPanel />
			</ViewPaneShown.Provider>,
		);
		await vi.waitFor(() =>
			expect(sent.filter(request => request.action === "load")).toEqual([
				{ action: "load", url: "http://localhost:61001/app" },
			]),
		);
		expect(hostPort).toHaveBeenCalledWith("far", 5173);
		await act(async () => useTabsStore.getState().reset());
	});

	it("hides its page while the pane's host is kept off screen", async () => {
		useUiStore.setState({ panelVisible: true, panelTab: "preview" });
		await render(
			<ViewPaneShown.Provider value={false}>
				<PreviewPanel />
			</ViewPaneShown.Provider>,
		);
		await act(async () => pushState?.({ url: "http://localhost:3000/", loading: false }));
		expect(lastLayout()).toMatchObject({ action: "layout", visible: false });
	});

	it("in the side panel shows its page while the panel shows Preview", async () => {
		await render(<PreviewPanel />);
		await act(async () => pushState?.({ url: "http://localhost:3000/", loading: false }));
		expect(lastLayout()).toMatchObject({ action: "layout", visible: false });
		await act(async () => useUiStore.setState({ panelVisible: true, panelTab: "preview" }));
		expect(lastLayout()).toMatchObject({ action: "layout", visible: true });
	});
});

describe("the Preview without a browser to run", () => {
	const button = (label: string) =>
		[...document.querySelectorAll("button")].find(item => item.textContent === label) as unknown as
			| { click(): void }
			| undefined;

	it("says what to install, opens Chrome's download and gives way once a browser runs", async () => {
		refusal = PREVIEW_BROWSER_MISSING;
		useUiStore.setState({ panelVisible: true, panelTab: "preview" });
		await render(<PreviewPanel />);
		const notice = () => document.querySelector("[data-preview-browser-missing]")?.textContent ?? "";
		expect(notice()).toContain("Preview needs Chrome");
		expect(notice()).toContain("Microsoft Edge or Chromium");
		expect(notice()).not.toContain("Brave");
		await act(async () => button("Get Chrome")?.click());
		expect(opened).toEqual([PREVIEW_BROWSER_DOWNLOAD]);
		// Still none: the notice stays.
		await act(async () => button("Retry")?.click());
		expect(sent.at(-1)).toEqual({ action: "reload" });
		expect(notice()).toContain("Preview needs Chrome");
		// Installed: the Preview the shell now makes replaces the notice with its start page.
		refusal = null;
		await act(async () => button("Retry")?.click());
		await act(async () => pushState?.({ url: "", error: null, loading: false }));
		expect(document.querySelector("[data-preview-browser-missing]")).toBeNull();
		expect(document.body.textContent).toContain("Enter URL");
	});
});
