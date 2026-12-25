import { parseHTML } from "linkedom";
import { act, useLayoutEffect } from "react";
import type { Root } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import { showsPanel, useUiStore } from "../stores/ui";

const { document, window } = parseHTML("<html><body></body></html>");
Object.assign(globalThis as Record<string, unknown>, { document, window, IS_REACT_ACT_ENVIRONMENT: true });

/** A window whose width the test sets: `(min-width: N px)` answers from it and tells its listeners when it changes. */
let width = 1440;
const listeners = new Set<() => void>();
Object.defineProperty(window, "matchMedia", {
	configurable: true,
	value: (query: string) => ({
		get matches() {
			const min = /min-width:\s*(\d+)px/.exec(query);
			return min === null || width >= Number(min[1]);
		},
		media: query,
		addEventListener: (_: string, listener: () => void) => listeners.add(listener),
		removeEventListener: (_: string, listener: () => void) => listeners.delete(listener),
	}),
});

const { createRoot } = await import("react-dom/client");
const { PANEL_OPEN_MIN_PX, usePanelFollowsWidth, usePanelRoom } = await import("./use-panel-follows-width");

/** The hook's answer at the last render: whether the panel on screen has stood since the first frame. */
let sinceLaunch = false;

function Probe({ shell }: { shell: "phone" | "tablet-portrait" | "tablet-landscape" | null }) {
	sinceLaunch = usePanelFollowsWidth(
		usePanelRoom(shell),
		useUiStore(s => s.panelVisible && showsPanel(s)),
	);
	return null;
}

/** Notes whether the panel is open when the first frame is about to be painted (a parent's layout effect runs last). */
function FirstFrame({ painted }: { painted: boolean[] }) {
	useLayoutEffect(() => {
		painted.push(useUiStore.getState().panelVisible);
	}, [painted]);
	return <Probe shell={null} />;
}

let root: Root | null = null;
const initialUi = useUiStore.getState();

async function mount(shell: "phone" | "tablet-portrait" | "tablet-landscape" | null = null): Promise<void> {
	root = createRoot(document.createElement("div") as unknown as Element);
	await act(async () => root?.render(<Probe shell={shell} />));
}

async function resize(next: number): Promise<void> {
	width = next;
	await act(async () => {
		for (const listener of listeners) listener();
	});
}

afterEach(async () => {
	await act(async () => root?.unmount());
	root = null;
	width = 1440;
	listeners.clear();
	useUiStore.setState(initialUi, true);
});

describe("the side panel follows the window's width", () => {
	it("opens on a wide window's first frame and never on a narrow one", async () => {
		useUiStore.setState({ panelVisible: false });
		await mount();
		expect(useUiStore.getState().panelVisible).toBe(true);
		await act(async () => root?.unmount());
		useUiStore.setState({ panelVisible: false });
		width = PANEL_OPEN_MIN_PX - 1;
		await mount();
		expect(useUiStore.getState().panelVisible).toBe(false);
	});

	it("is open before the first frame is painted, as the boot shell drew it", async () => {
		useUiStore.setState({ panelVisible: false });
		const painted: boolean[] = [];
		root = createRoot(document.createElement("div") as unknown as Element);
		await act(async () => root?.render(<FirstFrame painted={painted} />));
		expect(painted).toEqual([true]);
	});

	it("has no entrance to play while it stands since the first frame, and has one again once it has left", async () => {
		useUiStore.setState({ panelVisible: false });
		await mount();
		expect(sinceLaunch).toBe(true);
		await act(async () => useUiStore.getState().togglePanel());
		expect(sinceLaunch).toBe(false);
		await act(async () => useUiStore.getState().togglePanel());
		expect(useUiStore.getState().panelVisible).toBe(true);
		expect(sinceLaunch).toBe(false);
	});

	it("plays its entrance when the first frame had no panel: a narrow window, or a page that shows none", async () => {
		useUiStore.setState({ panelVisible: false });
		width = PANEL_OPEN_MIN_PX - 1;
		await mount();
		await resize(1440);
		await act(async () => useUiStore.setState({ panelVisible: true }));
		expect(sinceLaunch).toBe(false);
		await act(async () => root?.unmount());
		useUiStore.setState({ panelVisible: false, destination: "agents" });
		await mount();
		expect(useUiStore.getState().panelVisible).toBe(true);
		await act(async () => useUiStore.setState({ destination: "session" }));
		expect(sinceLaunch).toBe(false);
	});

	it("steps aside when the window narrows and comes back when it widens", async () => {
		await mount();
		expect(useUiStore.getState().panelVisible).toBe(true);
		await resize(PANEL_OPEN_MIN_PX - 1);
		expect(useUiStore.getState().panelVisible).toBe(false);
		await resize(PANEL_OPEN_MIN_PX);
		expect(useUiStore.getState().panelVisible).toBe(true);
	});

	it("leaves a panel the person closed closed, and one they opened in a narrow window open", async () => {
		await mount();
		await act(async () => useUiStore.getState().togglePanel());
		expect(useUiStore.getState().panelVisible).toBe(false);
		await resize(900);
		await resize(1600);
		expect(useUiStore.getState().panelVisible).toBe(false);
		await resize(900);
		await act(async () => useUiStore.getState().togglePanel());
		await resize(1600);
		expect(useUiStore.getState().panelVisible).toBe(true);
	});

	it("never opens by itself on a phone or a portrait tablet, however wide", async () => {
		useUiStore.setState({ panelVisible: false });
		width = 1600;
		await mount("tablet-portrait");
		expect(useUiStore.getState().panelVisible).toBe(false);
	});

	it("keeps a panel whose Files editor holds unsaved edits when the window narrows", async () => {
		await mount();
		useUiStore.setState({ fileEditDirty: true, filesPaneTabId: null });
		await resize(900);
		expect(useUiStore.getState().panelVisible).toBe(true);
	});
});
