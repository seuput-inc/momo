/**
 * `ImageCompare`: two pictures under one divider, moved by a pointer, a finger or the arrow keys, read on the
 * session's own computer as every reply picture is. Linkedom harness, the production surface.
 */
import { parseHTML } from "linkedom";
import { act } from "react";
import type { Root } from "react-dom/client";
import { afterEach, beforeAll, beforeEach, expect, it, vi } from "vitest";
import type { IpcFsReadImageResult } from "../../../../shared/ipc-types";

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis as Record<string, unknown>, {
	document,
	window,
	Event,
	HTMLElement,
	Element,
	Node,
	getComputedStyle: () => ({ getPropertyValue: () => "" }),
	IS_REACT_ACT_ENVIRONMENT: true,
});

const readImage = vi.fn<(path: string, tabId?: string, shown?: boolean) => Promise<IpcFsReadImageResult>>();
Object.assign(window, {
	omp: {
		fs: { readImage, read: async () => ({ ok: false }), filePreview: async () => ({ ok: false }) },
		system: { openPath: vi.fn(async () => ({ ok: true })) },
	},
});

// After the linkedom globals above: react-dom and the components read `document`/`window` when they load.
const { createRoot } = await import("react-dom/client");
const { I18nProvider } = await import("../../i18n");
const { preloadMarkdownPipeline } = await import("../../markdown");
const { SurfaceView } = await import("./SurfaceView");
const { sessionOf } = await import("./views-test-kit");
const { TabRuntimeProvider } = await import("../../tab-runtime-provider");
const { deleteSessionRuntime } = await import("../../../stores/session-runtime-context");
const { useRemoteStore } = await import("../../../stores/remote");
const { useTabsStore } = await import("../../../stores/tabs");

const srcOf = (path: string) => `data:image/png;base64,${btoa(path)}`;
let root: Root | undefined;

beforeAll(() => preloadMarkdownPipeline());
beforeEach(() => {
	readImage.mockImplementation(async path =>
		path.includes("gone")
			? { ok: false, dataUrl: null, mime: null, size: 0, error: "ENOENT" }
			: { ok: true, dataUrl: srcOf(path), mime: "image/png", size: 8 },
	);
});
afterEach(async () => {
	await act(async () => root?.unmount());
	root = undefined;
	document.body.innerHTML = "";
	readImage.mockReset();
	vi.useRealTimers();
	vi.unstubAllGlobals();
	useRemoteStore.getState().reset();
	deleteSessionRuntime("remote-tab");
	useTabsStore.setState({ tabs: [], activeTabId: null });
});

const settle = async () => {
	for (let i = 0; i < 4; i++) await act(async () => await Promise.resolve());
};

async function render(props: Record<string, unknown>, tabId?: string): Promise<void> {
	const surface = sessionOf([
		{ id: "root", component: "ImageCompare", before: "/shots/before.png", after: "/shots/after.png", ...props },
	]).surface("s");
	if (!surface) throw new Error("no surface");
	const container = document.createElement("div");
	document.body.appendChild(container);
	root = createRoot(container as unknown as globalThis.Element);
	const body = <SurfaceView inert={false} surface={surface} />;
	await act(async () =>
		root?.render(
			<I18nProvider>{tabId ? <TabRuntimeProvider tabId={tabId}>{body}</TabRuntimeProvider> : body}</I18nProvider>,
		),
	);
	await settle();
	const stage = document.querySelector("[data-a2ui-compare-stage]");
	if (stage) Object.assign(stage, { getBoundingClientRect: () => ({ left: 100, width: 200 }) });
}

const query = (selector: string) => {
	const found = document.querySelector(selector);
	if (!found) throw new Error(`no ${selector}`);
	return found;
};
const slider = () => query('[role="slider"]');
const at = () => Number(slider().getAttribute("aria-valuenow"));
const cut = () => query("[data-a2ui-compare-before]").getAttribute("style") ?? "";

/** An event with the fields React reads off a native one. Answers whether the view kept it from the browser. */
async function send(target: ReturnType<typeof query>, type: string, fields: Record<string, unknown>): Promise<boolean> {
	const event = Object.assign(new Event(type, { bubbles: true, cancelable: true }), fields);
	await act(async () => {
		target.dispatchEvent(event);
	});
	return event.defaultPrevented;
}
const pointer = (type: string, clientX: number, fields: Record<string, unknown> = {}) =>
	send(query("[data-a2ui-compare-stage]"), type, {
		pointerId: 1,
		pointerType: "mouse",
		button: 0,
		clientX,
		...fields,
	});
const key = (name: string, fields: Record<string, unknown> = {}) => send(slider(), "keydown", { key: name, ...fields });

it("lays the two pictures over each other with the divider in the middle and says so to a reader", async () => {
	await render({});
	expect(readImage.mock.calls.map(([path]) => path)).toEqual(["/shots/before.png", "/shots/after.png"]);
	expect([...document.querySelectorAll("img")].map(image => image.getAttribute("src"))).toEqual([
		srcOf("/shots/after.png"),
		srcOf("/shots/before.png"),
	]);
	expect(query("[data-a2ui-compare-before] img").getAttribute("src")).toBe(srcOf("/shots/before.png"));
	expect(at()).toBe(50);
	expect(cut()).toContain("inset(0 50% 0 0)");
	expect(slider().getAttribute("aria-valuemin")).toBe("0");
	expect(slider().getAttribute("aria-valuemax")).toBe("100");
	expect(slider().getAttribute("aria-valuetext")).toContain("50");
	expect(slider().getAttribute("tabindex")).toBe("0");
	expect(document.body.textContent).toContain("Before");
	expect(document.body.textContent).toContain("After");
});

it("takes the agent's labels, caption, start and fit, an edge included", async () => {
	await render({ beforeLabel: "v1", afterLabel: "v2", caption: "Denser rows", initialPosition: 30, fit: "cover" });
	expect(at()).toBe(30);
	expect(slider().getAttribute("aria-label")).toBe("Denser rows");
	expect(query("figcaption").textContent).toBe("Denser rows");
	expect(query("[data-a2ui-compare-before]").textContent).toBe("v1");
	expect(document.body.textContent).toContain("v2");
	for (const image of document.querySelectorAll("img")) expect(image.classList.contains("object-cover")).toBe(true);
	await act(async () => root?.unmount());
	document.body.innerHTML = "";
	await render({ initialPosition: 0 });
	expect(at()).toBe(0);
});

it("follows a mouse from the press to its release, no further than the edges", async () => {
	await render({});
	await pointer("pointermove", 120);
	expect(at()).toBe(50);
	expect(await pointer("pointerdown", 150)).toBe(true);
	expect(at()).toBe(25);
	expect(cut()).toContain("inset(0 75% 0 0)");
	await pointer("pointermove", 180);
	expect(at()).toBe(40);
	await pointer("pointermove", 20);
	expect(at()).toBe(0);
	await pointer("pointermove", 900);
	expect(at()).toBe(100);
	await pointer("pointerup", 260);
	expect(at()).toBe(80);
	await pointer("pointermove", 120);
	expect(at()).toBe(80);
	// The other buttons are the page's own.
	expect(await pointer("pointerdown", 120, { button: 2 })).toBe(false);
	expect(at()).toBe(80);
});

it("moves with a finger that goes sideways or taps, and stays when the chat takes the finger to scroll", async () => {
	await render({});
	const touch = { pointerType: "touch", pointerId: 7 };
	await pointer("pointerdown", 150, touch);
	await pointer("pointermove", 152, touch);
	expect(at()).toBe(50);
	await pointer("pointercancel", 152, touch);
	await pointer("pointermove", 180, touch);
	expect(at()).toBe(50);

	await pointer("pointerdown", 150, touch);
	await pointer("pointermove", 170, touch);
	expect(at()).toBe(35);
	// A second finger moves nothing.
	await pointer("pointerdown", 290, { ...touch, pointerId: 8 });
	await pointer("pointermove", 290, { ...touch, pointerId: 8 });
	expect(at()).toBe(35);
	await pointer("pointerup", 170, touch);

	await pointer("pointerdown", 240, touch);
	await pointer("pointerup", 240, touch);
	expect(at()).toBe(70);
});

it("moves with the arrow keys, further with Shift or Page, to an end with Home and End", async () => {
	await render({});
	for (const [name, fields, expected] of [
		["ArrowLeft", {}, 48],
		["ArrowRight", {}, 50],
		["ArrowUp", {}, 52],
		["ArrowDown", {}, 50],
		["ArrowLeft", { shiftKey: true }, 40],
		["PageUp", {}, 50],
		["PageDown", {}, 40],
		["Home", {}, 0],
		["ArrowLeft", {}, 0],
		["End", {}, 100],
		["ArrowRight", {}, 100],
	] as const) {
		expect(await key(name, fields), name).toBe(true);
		expect(at(), name).toBe(expected);
	}
	expect(await key("ArrowLeft", { metaKey: true })).toBe(false);
	expect(await key("Tab")).toBe(false);
	expect(at()).toBe(100);
});

it("takes the taller picture's shape so both keep their width", async () => {
	await render({});
	const [after, before] = document.querySelectorAll("img");
	Object.assign(after, { naturalWidth: 1000, naturalHeight: 500 });
	Object.assign(before, { naturalWidth: 1000, naturalHeight: 800 });
	for (const image of [after, before])
		await act(async () => {
			image.dispatchEvent(new Event("load"));
		});
	expect(query("[data-a2ui-compare-stage]").getAttribute("style")).toContain("1.25");
});

it("reads a paired computer's pictures through its own tab, a group bot's included", async () => {
	const tab = { cwd: "/work", status: "ready", kind: "agent", unreadDone: false } as const;
	useTabsStore.setState({
		activeTabId: "local",
		tabs: [
			{ ...tab, id: "local" },
			{ ...tab, id: "remote-tab", device: "host-b" },
		],
	});
	await render({ before: "file:///C:/My%20Images/a.png", after: "./shots/b.png" }, "remote-tab");
	expect(readImage.mock.calls).toEqual([
		["C:/My Images/a.png", "remote-tab", true],
		["./shots/b.png", "remote-tab", true],
	]);
	expect(at()).toBe(50);
});

it("shows the pictures apart when one cannot be read, and never loads a web address", async () => {
	await render({ after: "/shots/gone.png" });
	expect(document.querySelector('[role="slider"]')).toBeNull();
	const apart = query("[data-a2ui-compare-apart]");
	expect([...apart.querySelectorAll("img")].map(image => image.getAttribute("src"))).toEqual([
		srcOf("/shots/before.png"),
	]);
	expect(apart.textContent).toContain("After");
	await act(async () => root?.unmount());
	document.body.innerHTML = "";
	readImage.mockClear();
	await render({ after: "https://example.com/after.png" });
	expect(document.querySelector('[role="slider"]')).toBeNull();
	expect(document.querySelector('img[src^="http"]')).toBeNull();
	expect(readImage.mock.calls.every(([path]) => path === "/shots/before.png")).toBe(true);
});

it("shows the pictures apart when the browser cannot draw one", async () => {
	await render({});
	await act(async () => {
		document.querySelector("img")?.dispatchEvent(new Event("error"));
	});
	expect(document.querySelector('[role="slider"]')).toBeNull();
	expect(document.querySelector("[data-a2ui-compare-apart]")).not.toBeNull();
});

it("reads nothing until the comparison is near the screen", async () => {
	vi.useFakeTimers();
	let show: ((near: boolean) => void) | undefined;
	vi.stubGlobal(
		"IntersectionObserver",
		class {
			constructor(callback: (entries: { isIntersecting: boolean }[]) => void) {
				show = near => callback([{ isIntersecting: near }]);
			}
			observe() {}
			disconnect() {}
		},
	);
	await render({});
	expect(readImage).not.toHaveBeenCalled();
	expect(document.querySelector('[role="slider"]')).toBeNull();
	await act(async () => {
		show?.(true);
		vi.advanceTimersByTime(500);
	});
	await settle();
	expect(readImage).toHaveBeenCalledTimes(2);
	expect(at()).toBe(50);
});
