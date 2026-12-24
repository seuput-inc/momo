/**
 * Figure rows: a reply paragraph of pictures only (a before/after pair, a gallery of screenshots) shows each picture
 * large with its alt text as caption, in one row that opens zoomed and steps through that row's pictures. A picture
 * inside prose stays inline, and a paragraph holding a video or a document is left as written. Linkedom harness.
 */
import { parseHTML } from "linkedom";
import { act } from "react";
import type { Root } from "react-dom/client";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import type { IpcFsReadImageResult } from "../../shared/ipc-types";

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis as Record<string, unknown>, {
	document,
	window,
	Event,
	HTMLElement,
	Element,
	Node,
	IS_REACT_ACT_ENVIRONMENT: true,
});

const readImage = vi.fn(
	async (path: string, _tabId?: string, _shown?: boolean): Promise<IpcFsReadImageResult> =>
		path.includes("gone")
			? { ok: false, dataUrl: null, mime: null, size: 0, error: "missing" }
			: { ok: true, dataUrl: `data:image/png;base64,${btoa(path)}`, mime: "image/png", size: 8 },
);
Object.assign(window, {
	omp: {
		fs: { readImage, read: async () => ({ ok: false }), filePreview: async () => ({ ok: false }) },
		system: { openPath: vi.fn(async () => ({ ok: true })) },
	},
});

// After the linkedom globals above: react-dom and the components read `document`/`window` when they load.
const { createRoot } = await import("react-dom/client");
const { I18nProvider } = await import("./i18n");
const { MarkdownRenderer, preloadMarkdownPipeline } = await import("./markdown");
const { preloadImageViewer } = await import("../components/common/ZoomableImage");

const { TabRuntimeProvider } = await import("./tab-runtime-provider");
const { deleteSessionRuntime } = await import("../stores/session-runtime-context");
const { useRemoteStore } = await import("../stores/remote");
const { useTabsStore } = await import("../stores/tabs");

let container: InstanceType<typeof HTMLElement>;
let root: Root;

beforeAll(() => Promise.all([preloadMarkdownPipeline(), preloadImageViewer()]));

async function render(content: string, tabId?: string): Promise<void> {
	container = document.createElement("div");
	document.body.appendChild(container);
	root = createRoot(container as unknown as globalThis.Element);
	const body = <MarkdownRenderer content={content} />;
	await act(async () =>
		root.render(
			<I18nProvider>{tabId ? <TabRuntimeProvider tabId={tabId}>{body}</TabRuntimeProvider> : body}</I18nProvider>,
		),
	);
	for (let i = 0; i < 4; i++) await act(async () => await Promise.resolve());
}

/** Each figure row as the captions of its pictures, in order. */
function rows(): string[][] {
	return [...container.querySelectorAll("[data-figure-row]")].map(row =>
		[...row.querySelectorAll("figure")].map(figure => figure.querySelector("figcaption")?.textContent ?? ""),
	);
}

afterEach(async () => {
	await act(async () => root?.unmount());
	container?.remove();
	document.body.innerHTML = "";
	readImage.mockReset();
	vi.useRealTimers();
	vi.unstubAllGlobals();
	useRemoteStore.getState().reset();
	deleteSessionRuntime("remote-tab");
	useTabsStore.setState({ tabs: [], activeTabId: null });
});

it("skips pictures passing through the viewport while the tail settles and loads each settled row once", async () => {
	vi.useFakeTimers();
	const observers: Array<(near: boolean) => void> = [];
	vi.stubGlobal(
		"IntersectionObserver",
		class {
			constructor(callback: (entries: { isIntersecting: boolean }[]) => void) {
				observers.push(near => callback([{ isIntersecting: near }]));
			}
			observe() {}
			disconnect() {}
		},
	);
	await render("Before ![one](/one.png) after\n\n![two](/two.png) ![three](/three.png)");
	expect(observers).toHaveLength(2);
	await act(async () => {
		for (const show of observers) {
			show(true);
			show(false);
		}
		vi.advanceTimersByTime(500);
	});
	expect(readImage).not.toHaveBeenCalled();
	await act(async () => {
		for (const show of observers) show(true);
		vi.advanceTimersByTime(500);
	});
	expect(readImage.mock.calls.map(([path]) => path).sort()).toEqual(["/one.png", "/three.png", "/two.png"]);
	const images = [...container.querySelectorAll("img")];
	expect(images).toHaveLength(3);
	for (const image of images) {
		expect(image.getAttribute("loading")).toBe("lazy");
		expect(image.getAttribute("decoding")).toBe("async");
	}
});

it("reads decoded reply pictures through the paired pane even when a local tab has focus", async () => {
	const tabId = "remote-tab";
	const deviceId = "host-b";
	useTabsStore.setState({
		activeTabId: "local",
		tabs: [
			{ id: "local", cwd: "/local", status: "ready", kind: "agent", unreadDone: false },
			{ id: tabId, device: deviceId, cwd: "/work", status: "ready", kind: "agent", unreadDone: false },
		],
	});
	await render(
		[
			"Preview ![preview](file:///Users/sample/Library/Application%20Support/preview.png)",
			"",
			"![drive](file:///C:/My%20Images/test.jpg)",
			"![absolute](/shots/after.webp)",
			"![relative](./shots/chart.svg)",
			"![missing](gone.gif)",
		].join("\n"),
		tabId,
	);
	const paths = [
		"/Users/sample/Library/Application Support/preview.png",
		"C:/My Images/test.jpg",
		"/shots/after.webp",
		"./shots/chart.svg",
	];
	expect(readImage.mock.calls).toEqual([...paths, "gone.gif"].map(path => [path, tabId, true]));
	expect([...container.querySelectorAll("img")].map(img => img.getAttribute("src"))).toEqual(
		paths.map(path => `data:image/png;base64,${btoa(path)}`),
	);
	expect(container.querySelector(".omp-md-image-chip")?.textContent).toContain("missing");
});

it("recovers failed bot pictures after the phone and the host tab reconnect without rereading loaded pictures", async () => {
	const tabId = "remote-tab";
	const tab = {
		id: tabId,
		device: "host-b",
		cwd: "/Users/sample/.momo/bots/home",
		status: "ready",
		kind: "agent",
		unreadDone: false,
	} as const;
	useTabsStore.setState({ tabs: [{ ...tab, status: "starting" }], activeTabId: tabId });
	const path = "/Users/sample/momo/workspaces/project/screen.png";
	const detached = { ok: false, dataUrl: null, mime: null, size: 0, error: "unknown_tab" } as const;
	readImage.mockResolvedValueOnce(detached);
	await render(`![shot](${path})\n![logo](./logo.png)`, tabId);
	expect(readImage).not.toHaveBeenCalled();
	await act(async () => useTabsStore.setState({ tabs: [tab] }));
	expect(container.querySelectorAll("img")).toHaveLength(1);

	await act(async () => useRemoteStore.setState({ awaitingReconnectState: true }));
	readImage.mockResolvedValueOnce(detached);
	await act(async () => useRemoteStore.setState({ awaitingReconnectState: false }));
	expect(readImage.mock.calls).toEqual([
		[path, tabId, true],
		["./logo.png", tabId, true],
		[path, tabId, true],
	]);
	await act(async () => useTabsStore.setState({ tabs: [{ ...tab, status: "starting" }] }));
	await act(async () => useTabsStore.setState({ tabs: [tab] }));
	expect(readImage.mock.calls.slice(3)).toEqual([[path, tabId, true]]);
	expect(container.querySelectorAll("img")).toHaveLength(2);
	expect(container.querySelector(".omp-md-image-chip")).toBeNull();
});

describe("figure rows in a reply", () => {
	it("shows a before/after pair as one captioned row that opens zoomed and steps to its partner", async () => {
		await render(
			[
				"Here is the changed look.",
				"",
				"![Before: the projects home](/shots/before.png)",
				"![After: one project open](/shots/after.png)",
			].join("\n"),
		);
		expect(rows()).toEqual([["Before: the projects home", "After: one project open"]]);
		expect(readImage.mock.calls.map(([path]) => path).sort()).toEqual(["/shots/after.png", "/shots/before.png"]);
		const pictures = container.querySelectorAll("[data-figure-row] [data-zoomable-image] img");
		expect([...pictures].map(img => img.getAttribute("src"))).toEqual([
			`data:image/png;base64,${btoa("/shots/before.png")}`,
			`data:image/png;base64,${btoa("/shots/after.png")}`,
		]);

		await act(async () => {
			container.querySelector("[data-zoomable-image]")?.dispatchEvent(new Event("click", { bubbles: true }));
		});
		const viewer = () => document.body.querySelector('[role="dialog"]');
		const shown = () => viewer()?.querySelector("[data-image-viewer] img")?.getAttribute("alt");
		expect(shown()).toBe("Before: the projects home");
		expect(viewer()?.textContent).toContain("1 of 2");
		await act(async () => {
			viewer()
				?.querySelector('[aria-label="Next image"]')
				?.dispatchEvent(new Event("click", { bubbles: true }));
		});
		expect(shown()).toBe("After: one project open");
	});

	it("reads absolute image destinations with spaces in prose and figures and steps across paragraphs", async () => {
		await render(
			[
				"A ![preview](/Users/sample/Library/Application Support/Momo/preview (1).png) in prose.",
				"",
				"![second](file:///C:/My Images/second.png)",
				"![third](</shots/third chart.png>)",
			].join("\n"),
		);
		expect(readImage.mock.calls.map(([path]) => path)).toEqual([
			"/Users/sample/Library/Application Support/Momo/preview (1).png",
			"C:/My Images/second.png",
			"/shots/third chart.png",
		]);
		container.classList.add("omp-session-pane");
		await act(async () =>
			container.querySelector("p [data-zoomable-image]")?.dispatchEvent(new Event("click", { bubbles: true })),
		);
		const dialog = document.body.querySelector('[role="dialog"]');
		expect(dialog?.parentElement?.parentElement).toBe(document.body);
		expect(dialog?.textContent).toContain("1 of 3");
		await act(async () =>
			dialog?.querySelector('[aria-label="Next image"]')?.dispatchEvent(new Event("click", { bubbles: true })),
		);
		expect(dialog?.querySelector("[data-image-viewer] img")?.getAttribute("alt")).toBe("second");
	});

	it("leaves quoted examples, escaped syntax and non-local spaced paths unread", async () => {
		await render(
			[
				"`![example](/My Photos/one.png)`",
				"\\![escaped](/My Photos/two.png)",
				"![remote](//cdn.example.com/My Photos/three.png)",
				"![remote](https://example.com/My Photos/four.png)",
				"![unfinished](/My Photos/five.png",
				"",
				"```md",
				"![example](/My Photos/six.png)",
				"```",
			].join("\n"),
		);
		expect(readImage).not.toHaveBeenCalled();
		expect(container.querySelector("img")).toBeNull();
	});

	it("removes an undecodable picture from the gallery and shows its path and failure", async () => {
		await render("![truncated](/shots/truncated.png)\n![good](/shots/ok.png)");
		const figure = container.querySelector("figure");
		await act(async () => figure?.querySelector("img")?.dispatchEvent(new Event("error")));
		expect(figure?.querySelector("[data-zoomable-image]")).toBeNull();
		expect(figure?.textContent).toContain("/shots/truncated.png");
		expect(figure?.querySelector("figcaption")).toBeNull();
		expect(figure?.textContent).toContain("Image couldn't load");
		await act(async () =>
			container.querySelector("[data-zoomable-image]")?.dispatchEvent(new Event("click", { bubbles: true })),
		);
		expect(document.body.querySelector('[aria-label="Previous image"]')).toBeNull();
	});

	it("makes each paragraph of pictures its own row, and a gallery one row of all its pictures", async () => {
		await render(
			[
				"![Before](/shots/before.png) ![After](/shots/after.png)",
				"",
				"![Home](/shots/home.png)",
				"![Project](/shots/project.png)",
				"![Settings](/shots/settings.png)",
			].join("\n"),
		);
		expect(rows()).toEqual([
			["Before", "After"],
			["Home", "Project", "Settings"],
		]);
	});

	it("keeps a picture inside prose inline, and holds a video or document card in a block, never inside a <p>", async () => {
		await render(
			[
				"The chart ![chart](/shots/chart.png) shows the drop.",
				"",
				"![Before](/shots/before.png)",
				"![demo](/out/demo.mp4)",
				"",
				"![Shot](/shots/shot.png)",
				"![notes](/docs/q3.xlsx)",
			].join("\n"),
		);
		expect(rows()).toEqual([]);
		expect(container.querySelector("p")?.textContent).toContain("shows the drop.");
		expect(container.querySelectorAll(".omp-md-p")).toHaveLength(2);
		expect(container.querySelector("p [data-file-card], p video, p audio")).toBeNull();
	});

	it("shows a picture that cannot be read as its caption and path, never a broken image", async () => {
		await render(["![Before](/shots/gone.png)", "![After](/shots/after.png)"].join("\n"));
		expect(rows()).toEqual([["", "After"]]);
		const [first, second] = container.querySelectorAll("[data-figure-row] figure");
		expect(first?.querySelector("img")).toBeNull();
		expect(first?.textContent?.match(/Before/g)).toHaveLength(1);
		expect(first?.querySelector(".omp-md-image-chip")?.className).toContain("--sc-text-muted");
		expect(first?.querySelector(".font-mono")?.className).not.toContain("opacity");
		expect(first?.textContent).toContain("/shots/gone.png");
		expect(second?.querySelector("img")).not.toBeNull();
	});
});

it.each(["click", "contextmenu"])("separates a linked picture's %s from the link and its menu", async type => {
	await render("[![Chart](/shots/chart.png)](https://example.com/report)");
	const picture = container.querySelector("[data-zoomable-image]");
	const link = container.querySelector("a");
	expect(link?.getAttribute("href")).toBe("https://example.com/report");
	expect(link?.textContent).toBe("https://example.com/report");
	expect(picture?.closest("a")).toBeNull();
	const event = new Event(type, { bubbles: true, cancelable: true });
	Object.assign(event, { clientX: 50, clientY: 70 });
	await act(async () => picture?.querySelector("img")?.dispatchEvent(event));
	expect(event.defaultPrevented).toBe(true);
	expect(document.querySelectorAll('[role="dialog"]')).toHaveLength(type === "click" ? 1 : 0);
	expect(document.querySelectorAll('[role="menu"]')).toHaveLength(type === "contextmenu" ? 1 : 0);
});

it("retains a mixed link's own formatted label beside its zoom control", async () => {
	await render("[![Chart](/shots/chart.png) **보고서 열기**](https://example.com/report)");
	expect(container.querySelector("a strong")?.textContent).toBe("보고서 열기");
	expect(container.querySelector("[data-zoomable-image]")?.closest("a")).toBeNull();
});
