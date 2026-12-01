/**
 * A split's panes past the chats (split-panes.tsx): a pane's content lives in a retained host that moves between
 * slots, so reshaping the tree (a move, a split beside it, folding to one pane) never draws it anew; the pane menu's
 * close scopes; a tab's view as a pane; the side panel's pointer to a view laid out in the split.
 */
import { parseHTML } from "linkedom";
import { act, type ReactNode, useState } from "react";
import { createPortal } from "react-dom";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { leafKey, type SplitLeaf, type SplitNode, splitLeaves } from "../../../shared/split-layout";
import { I18nProvider, translate } from "../../lib/i18n";
import { ensureTabRuntime } from "../../stores/tab-runtime";
import { useTabsStore } from "../../stores/tabs";
import { useUiStore } from "../../stores/ui";

vi.mock("./panel-view-slot", async () => {
	const { usePreviewShown } = await import("../panels/view-pane-shown");
	return {
		// The view reads whether its pane is drawn as the Preview does (`usePreviewShown`).
		PanelViewSlot: ({ panelTab }: { panelTab: string }) => (
			<div data-preview-shown={String(usePreviewShown())} data-view-slot={panelTab} />
		),
		preloadPanelViews: () => Promise.resolve(),
	};
});

const {
	openViewBeside,
	PaneSlot,
	PaneViewElsewhere,
	paneMenuItems,
	showInPanel,
	useDiscardFollowUps,
	useFilesPaneWanted,
	useRetainedHosts,
	ViewPane,
} = await import("./split-panes");

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis, { document, window, Event, HTMLElement, Element, Node, IS_REACT_ACT_ENVIRONMENT: true });

let focused: Element | null = null;
Object.defineProperty(document, "activeElement", { configurable: true, get: () => focused ?? document.body });
Object.assign(HTMLElement.prototype, {
	focus(this: Element) {
		focused = this;
	},
});

let root: Root | null = null;
let container: globalThis.HTMLElement;

async function render(node: ReactNode) {
	await act(async () => root?.render(<I18nProvider>{node}</I18nProvider>));
}

beforeEach(() => {
	container = document.createElement("div") as unknown as globalThis.HTMLElement;
	document.body.appendChild(container as never);
	root = createRoot(container);
});

afterEach(async () => {
	await act(async () => root?.unmount());
	root = null;
	container.remove();
	focused = null;
	useTabsStore.getState().reset();
	useUiStore.setState({
		panelTab: "files",
		panelVisible: false,
		pendingFileSwitch: null,
		fileEditDirty: false,
		fileEditTabId: null,
		discardedRetry: null,
		discardedForTabClose: null,
		filesPaneTabId: null,
		filesPaneOffScreen: false,
		destination: "session",
	});
});

/** How many times each pane's content was created: a pane drawn anew counts twice. */
const mounts = new Map<string, number>();

function Content({ id }: { id: string }) {
	useState(() => mounts.set(id, (mounts.get(id) ?? 0) + 1));
	return <input data-content={id} />;
}

/** A tree of slots in any shape, with each leaf's content rendered once into its host after it (as SplitWorkspace). */
function Tree({ node }: { node: SplitNode }) {
	const leaves = splitLeaves(node);
	const hostFor = useRetainedHosts(leaves.map(leafKey));
	const draw = (current: SplitNode): ReactNode =>
		"tabId" in current ? (
			<div data-slot={leafKey(current)} key={leafKey(current)}>
				<PaneSlot host={hostFor(leafKey(current))} />
			</div>
		) : (
			<div data-axis={current.axis}>
				{draw(current.first)}
				{draw(current.second)}
			</div>
		);
	return (
		<main>
			{draw(node)}
			{leaves.map(leaf => createPortal(<Content id={leafKey(leaf)} />, hostFor(leafKey(leaf)), leafKey(leaf)))}
		</main>
	);
}

const chat = (tabId: string): SplitLeaf => ({ tabId });
const pair = (axis: "columns" | "rows", first: SplitNode, second: SplitNode): SplitNode => ({
	axis,
	ratio: 0.5,
	first,
	second,
});

describe("retained pane hosts", () => {
	it("moves a pane's content between slots of any shape without drawing it anew, focus included", async () => {
		mounts.clear();
		const files: SplitLeaf = { tabId: "a", view: "files" };
		await render(<Tree node={pair("columns", chat("a"), pair("rows", chat("b"), files))} />);
		const input = container.querySelector('[data-content="a#files"]') as unknown as globalThis.HTMLElement;
		input.focus();
		expect(container.querySelector('[data-slot="a#files"] [data-content="a#files"]')).toBe(input);
		// Moved to the far left and nested the other way: the same element, the same instance, the focus back in it.
		await render(<Tree node={pair("rows", pair("columns", files, chat("a")), chat("b"))} />);
		expect(container.querySelector('[data-slot="a#files"] [data-content="a#files"]')).toBe(input);
		expect(mounts.get("a#files")).toBe(1);
		expect(mounts.get("a")).toBe(1);
		expect(focused).toBe(input);
		// Folded to one pane and back: still never drawn anew while it stays a leaf.
		await render(<Tree node={pair("columns", files, chat("b"))} />);
		await render(<Tree node={pair("columns", chat("b"), pair("rows", files, chat("c")))} />);
		expect(mounts.get("a#files")).toBe(1);
		expect(mounts.get("b")).toBe(1);
	});

	it("lays out more than four panes, each in its own slot", async () => {
		mounts.clear();
		const leaves = ["a", "b", "c", "d", "e", "f"].map(chat);
		const node = leaves
			.slice(1)
			.reduce<SplitNode>((tree, leaf, index) => pair(index % 2 ? "rows" : "columns", tree, leaf), leaves[0]!);
		await render(<Tree node={node} />);
		expect(container.querySelectorAll("[data-slot] [data-content]")).toHaveLength(6);
	});
});

function seed(split: SplitNode | null, active = "t0") {
	useTabsStore.setState({
		// Starting tabs: a switch to one routes main's view and reads nothing of its session yet.
		tabs: ["t0", "t1", "t2"].map(id => ({
			kind: "agent" as const,
			id,
			cwd: `/${id}`,
			status: "starting" as const,
			unreadDone: false,
		})),
		activeTabId: active,
		split: split && !("tabId" in split) ? split : null,
		bundles: new Map(),
	});
	for (const id of ["t0", "t1", "t2"]) ensureTabRuntime(id);
}

describe("the pane menu", () => {
	const t = (key: string, params?: Record<string, string | number>) => translate(key, params);

	it("offers the close scopes a pane has room for, in reading order", () => {
		seed(pair("columns", chat("t0"), pair("rows", chat("t1"), { tabId: "t1", view: "terminal" })));
		const ids = (leaf: SplitLeaf) =>
			paneMenuItems(t, leaf)
				.filter(item => item.id.startsWith("close") && !item.disabled)
				.map(item => item.id);
		expect(ids(chat("t0"))).toEqual(["close-pane", "close-others", "close-right"]);
		expect(ids(chat("t1"))).toEqual(["close-pane", "close-others", "close-left", "close-right"]);
		expect(ids({ tabId: "t1", view: "terminal" })).toEqual(["close-pane", "close-others", "close-left"]);
	});

	it("opens the tab's other views beside the pane and hands a view back to the side panel", () => {
		seed(pair("columns", chat("t0"), { tabId: "t0", view: "preview" }));
		const items = paneMenuItems(t, { tabId: "t0", view: "preview" }).map(item => item.id);
		expect(items).toEqual(expect.arrayContaining(["open-right-files", "open-down-terminal", "show-in-panel"]));
		expect(items).not.toContain("open-right-preview");
		expect(paneMenuItems(t, chat("t0")).map(item => item.id)).not.toContain("show-in-panel");
	});
});

describe("a tab's view as a pane", () => {
	it("draws the view of its own tab under a header that names the view and the session", async () => {
		seed(pair("columns", chat("t0"), { tabId: "t1", view: "files" }));
		await render(<ViewPane focused={false} leaf={{ tabId: "t1", view: "files" }} parts={{ title: "Beta" }} split />);
		const pane = container.querySelector('[data-pane-key="t1#files"]');
		expect(pane?.getAttribute("data-pane-view")).toBe("files");
		expect(pane?.querySelector("header")?.textContent).toContain("Files");
		expect(pane?.querySelector("header")?.textContent).toContain("Beta");
		expect(pane?.querySelector('[data-view-slot="files"]')).not.toBeNull();
		expect(pane?.querySelector("[data-pane-menu]")).not.toBeNull();
	});

	it("leaves the menu and the close out where the window shows one pane", async () => {
		seed(pair("columns", chat("t0"), { tabId: "t0", view: "terminal" }));
		await render(
			<ViewPane focused leaf={{ tabId: "t0", view: "terminal" }} parts={{ title: "Alpha" }} split={false} />,
		);
		expect(container.querySelector("[data-pane-menu]")).toBeNull();
		expect(container.querySelector('[data-view-slot="terminal"]')).not.toBeNull();
	});

	it("the side panel points to the pane and takes the view back", async () => {
		seed(pair("columns", chat("t0"), { tabId: "t0", view: "preview" }));
		await render(<PaneViewElsewhere leaf={{ tabId: "t0", view: "preview" }} />);
		expect(container.textContent).toContain("Preview is open in split view");
		const back = [...container.querySelectorAll("button")].find(button =>
			button.textContent?.includes("Show in side panel"),
		);
		window.omp = { tabs: { setView: vi.fn(async () => true), setActive: vi.fn(async () => true) } } as never;
		await act(async () => (back as unknown as globalThis.HTMLElement).click());
		expect(useTabsStore.getState().split).toBeNull();
		expect(useUiStore.getState().panelTab).toBe("preview");
		expect(useUiStore.getState().panelVisible).toBe(true);
	});
});

function FollowUps() {
	useDiscardFollowUps();
	return null;
}

describe("a close held by the Files editor's unsaved edits", () => {
	it("goes ahead once they are discarded, the side panel shut or not", async () => {
		const original = useTabsStore.getState();
		const closeTab = vi.fn(async () => {});
		const removePanes = vi.fn(async () => {});
		try {
			useTabsStore.setState({ closeTab, removePanes });
			await render(<FollowUps />);
			expect(closeTab).not.toHaveBeenCalled();
			await act(async () => useUiStore.setState({ discardedForTabClose: "t0" }));
			expect(closeTab).toHaveBeenCalledExactlyOnceWith("t0");
			expect(useUiStore.getState().discardedForTabClose).toBeNull();
			// A layout change runs again whole once the edits are gone.
			const retry = vi.fn(() => useTabsStore.getState().removePanes(["t1#files", "t2"]));
			await act(async () => useUiStore.getState().holdUntilDiscard(retry));
			expect(retry).not.toHaveBeenCalled();
			await act(async () => useUiStore.getState().resolveFileSwitch(true));
			expect(retry).toHaveBeenCalledOnce();
			expect(removePanes).toHaveBeenCalledExactlyOnceWith(["t1#files", "t2"]);
			expect(useUiStore.getState().discardedRetry).toBeNull();
		} finally {
			useTabsStore.setState({ closeTab: original.closeTab, removePanes: original.removePanes });
		}
	});
});

function mockOmp() {
	const omp = { tabs: { setView: vi.fn(async () => true), setActive: vi.fn(async () => true) } };
	window.omp = omp as never;
	return omp;
}

const pressed = (label: string) =>
	act(async () =>
		(
			[...container.querySelectorAll("button")].find(button =>
				button.textContent?.includes(label),
			) as unknown as globalThis.HTMLElement
		).click(),
	);

describe("a view pane's own visibility", () => {
	it("tells its view whether the pane is drawn, whatever the side panel shows", async () => {
		seed(pair("columns", chat("t0"), { tabId: "t0", view: "preview" }));
		useUiStore.setState({ panelVisible: false, panelTab: "diff" });
		await render(<ViewPane focused leaf={{ tabId: "t0", view: "preview" }} parts={{ title: "Alpha" }} split />);
		expect(container.querySelector("[data-view-slot]")?.getAttribute("data-preview-shown")).toBe("true");
		await render(
			<ViewPane focused leaf={{ tabId: "t0", view: "preview" }} parts={{ title: "Alpha" }} shown={false} split />,
		);
		expect(container.querySelector("[data-view-slot]")?.getAttribute("data-preview-shown")).toBe("false");
		await act(async () => useUiStore.setState({ destination: "settings" }));
		await render(<ViewPane focused leaf={{ tabId: "t0", view: "preview" }} parts={{ title: "Alpha" }} split />);
		expect(container.querySelector("[data-view-slot]")?.getAttribute("data-preview-shown")).toBe("false");
	});
});

describe("the side panel's pointer to a pane of a remembered split", () => {
	const filesOfT0: SplitLeaf & { view: "files" } = { tabId: "t0", view: "files" };

	it("Go to pane brings the split back with that pane in focus", async () => {
		mockOmp();
		seed(pair("columns", chat("t1"), chat("t2")), "t1");
		useTabsStore.setState({ rememberedSplits: [pair("columns", chat("t0"), filesOfT0) as never] });
		await render(<PaneViewElsewhere leaf={filesOfT0} />);
		await pressed("Go to pane");
		const tabs = useTabsStore.getState();
		expect(tabs.activeTabId).toBe("t0");
		expect(splitLeaves(tabs.split!).map(leafKey)).toEqual(["t0", "t0#files"]);
		expect(tabs.paneFocus).toBe("t0#files");
		expect(tabs.rememberedSplits.map(split => splitLeaves(split).map(leafKey))).toEqual([["t1", "t2"]]);
	});

	it("Show in side panel takes the pane out of the remembered split and stays on the session in focus", async () => {
		for (const view of ["files", "terminal", "preview"] as const) {
			mockOmp();
			seed(null, "t1");
			const leaf = { tabId: "t0", view };
			useTabsStore.setState({ rememberedSplits: [pair("columns", chat("t0"), leaf) as never] });
			await render(<PaneViewElsewhere leaf={leaf} />);
			await pressed("Show in side panel");
			const tabs = useTabsStore.getState();
			expect(tabs.rememberedSplits).toEqual([]);
			expect(tabs.activeTabId).toBe("t1");
			expect(tabs.split).toBeNull();
			expect(useUiStore.getState()).toMatchObject({ panelTab: view, panelVisible: true });
			useUiStore.setState({ panelVisible: false });
		}
	});
});

describe("Discard finishes what waited on the Files editor's unsaved edits", () => {
	it("Open Files beside the session, from an editor with unsaved edits in the side panel", async () => {
		mockOmp();
		seed(null);
		useUiStore.setState({ panelVisible: true, panelTab: "files", fileEditDirty: true, fileEditTabId: "t0" });
		await render(<FollowUps />);
		await act(async () => openViewBeside("files"));
		expect(useTabsStore.getState().split).toBeNull();
		expect(useUiStore.getState().pendingFileSwitch).not.toBeNull();
		// Cancel keeps everything as it was.
		await act(async () => useUiStore.getState().resolveFileSwitch(false));
		expect(useUiStore.getState().fileEditDirty).toBe(true);
		await act(async () => openViewBeside("files"));
		await act(async () => useUiStore.getState().resolveFileSwitch(true));
		expect(splitLeaves(useTabsStore.getState().split!).map(leafKey)).toEqual(["t0", "t0#files"]);
		// The panel showed Files, which now has its pane: it closes.
		expect(useUiStore.getState().panelVisible).toBe(false);
	});

	it("Show in side panel on a Files pane with unsaved edits", async () => {
		mockOmp();
		seed(pair("columns", chat("t0"), { tabId: "t0", view: "files" }));
		useUiStore.setState({ panelVisible: false, fileEditDirty: true, fileEditTabId: "t0" });
		await render(<FollowUps />);
		await act(async () => showInPanel({ tabId: "t0", view: "files" }));
		expect(useTabsStore.getState().split).not.toBeNull();
		expect(useUiStore.getState().panelVisible).toBe(false);
		await act(async () => useUiStore.getState().resolveFileSwitch(true));
		expect(useTabsStore.getState().split).toBeNull();
		expect(useUiStore.getState()).toMatchObject({ panelTab: "files", panelVisible: true });
	});
});

function Wanted({ single }: { single: boolean }) {
	useFilesPaneWanted(single);
	return null;
}

describe("a file opened while the Files editor is a pane", () => {
	it("hands an off-screen pane back to the side panel with the file just opened", async () => {
		mockOmp();
		seed(null, "t1");
		useTabsStore.setState({
			rememberedSplits: [pair("columns", chat("t0"), { tabId: "t0", view: "files" }) as never],
		});
		useUiStore.setState({ filesPaneTabId: "t0", filesPaneOffScreen: true });
		await render(<Wanted single={false} />);
		await act(async () => useUiStore.getState().openFilePreview("/t1/b.ts"));
		expect(useTabsStore.getState().rememberedSplits).toEqual([]);
		expect(useTabsStore.getState().activeTabId).toBe("t1");
		expect(useUiStore.getState()).toMatchObject({
			filePreviewPath: "/t1/b.ts",
			panelTab: "files",
			panelVisible: true,
		});
	});

	it("brings a pane of the split on screen into view where the window draws one pane", async () => {
		mockOmp();
		seed(pair("columns", chat("t1"), { tabId: "t0", view: "files" }), "t1");
		useUiStore.setState({ filesPaneTabId: "t0", filesPaneOffScreen: false });
		await render(<Wanted single />);
		await act(async () => useUiStore.getState().openFilePreview("/t0/a.ts"));
		expect(useTabsStore.getState().paneFocus).toBe("t0#files");
		expect(useTabsStore.getState().activeTabId).toBe("t0");
		expect(useUiStore.getState().panelVisible).toBe(false);
	});
});
