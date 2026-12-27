/** What a hand does to the picture, against the real layout: it runs on the page here, one step for each frame. */
import { parseHTML } from "linkedom";
import { act } from "react";
import type { Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createDomRoot, dispatch, mountWithI18n } from "../../test-support/dom-fixture";
import type { GraphLayout } from "./graph-layout";
import type { GraphModel } from "./graph-model";
import { GRAPH_DEFAULTS } from "./graph-settings";

const WIDTH = 800;
const HEIGHT = 600;
const { document, window, Event, HTMLElement, Node, MutationObserver } = parseHTML("<html><body></body></html>");
let frames = new Map<number, FrameRequestCallback>();
let asked = 0;
Object.assign(globalThis as Record<string, unknown>, {
	document,
	window,
	Event,
	HTMLElement,
	Node,
	MutationObserver,
	IS_REACT_ACT_ENVIRONMENT: true,
	requestAnimationFrame: (callback: FrameRequestCallback) => {
		frames.set(++asked, callback);
		return asked;
	},
	cancelAnimationFrame: (id: number) => frames.delete(id),
	getComputedStyle: () => ({ getPropertyValue: () => "" }),
});
Object.assign(window, { setTimeout, clearTimeout });
// No picture to draw on: the camera stays at the origin with a scale of 1.
Object.assign(HTMLElement.prototype, {
	getContext: () => null,
	setPointerCapture() {},
	getBoundingClientRect: () => ({ left: 0, top: 0, width: WIDTH, height: HEIGHT }),
});
Object.defineProperties(HTMLElement.prototype, { clientWidth: { value: WIDTH }, clientHeight: { value: HEIGHT } });

let layout: GraphLayout;
vi.mock("./graph-layout", async original => {
	const real = await original<typeof import("./graph-layout")>();
	return {
		...real,
		createGraphLayout: (input: Parameters<typeof real.createGraphLayout>[0]) => {
			layout = real.createGraphLayout(input);
			vi.spyOn(layout, "hold");
			return layout;
		},
	};
});
const { createRoot } = await import("react-dom/client");
const { GraphCanvas } = await import("./GraphCanvas");

const model: GraphModel = {
	nodes: ["a", "b", "c"].map(name => ({
		id: `${name}.md`,
		path: `${name}.md`,
		title: name,
		kind: "document",
		type: "other",
		project: "",
		status: "active",
		degree: 1,
	})),
	links: [
		{ source: 0, target: 1, kind: "link" },
		{ source: 1, target: 2, kind: "link" },
	],
	near: [[1], [0, 2], [1]],
};

let root: Root;
let container: Element;
/** Runs up to `most` frames; true once the graph says it rests. */
const settle = async (most: number): Promise<boolean> => {
	for (let frame = 0; frame < most && frames.size > 0; frame++) {
		const due = frames;
		frames = new Map();
		await act(async () => {
			for (const callback of due.values()) callback(performance.now());
		});
	}
	return container.querySelector("[data-graph-resting]") !== null;
};
const canvas = () => container.querySelector("[data-graph-nodes]") as unknown as EventTarget;
const point = (type: string, pointerId: number, at: { x: number; y: number }) =>
	dispatch(
		canvas(),
		Object.assign(new Event(type, { bubbles: true, cancelable: true }), {
			pointerId,
			pointerType: "touch",
			button: 0,
			clientX: at.x,
			clientY: at.y,
		}) as unknown as globalThis.Event,
	);

beforeEach(async () => {
	frames = new Map();
	({ root, container } = createDomRoot(document as unknown as Document, createRoot));
	await mountWithI18n(
		root,
		<GraphCanvas
			clusters={null}
			covered={false}
			currentPath={null}
			marked={null}
			model={model}
			onOpen={() => {}}
			onSelect={() => {}}
			phone
			picked={null}
			ref={null}
			selected={-1}
			settings={GRAPH_DEFAULTS}
			typeName={() => ""}
		/>,
	);
	expect(await settle(300)).toBe(true);
});
afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
});

it("lets a dragged page go when a second finger makes a pinch of it, and comes to rest", async () => {
	const at = { x: WIDTH / 2 + (layout.positions[0] ?? 0), y: HEIGHT / 2 + (layout.positions[1] ?? 0) };
	await point("pointerdown", 1, at);
	await point("pointermove", 1, { x: at.x + 60, y: at.y });
	expect(layout.hold).toHaveBeenLastCalledWith(0, expect.objectContaining({ x: expect.any(Number) }));
	// Held, the graph never rests.
	expect(await settle(300)).toBe(false);

	await point("pointerdown", 2, { x: 20, y: 20 });
	expect(layout.hold).toHaveBeenLastCalledWith(0, null);
	await point("pointermove", 2, { x: 30, y: 30 });
	await point("pointerup", 2, { x: 30, y: 30 });
	await point("pointerup", 1, at);
	expect(await settle(300)).toBe(true);
	expect(frames.size).toBe(0);
});

it("leaves a key with a modifier to the app and the browser", async () => {
	const press = async (more: object) => {
		const event = Object.assign(new Event("keydown", { bubbles: true, cancelable: true }), { key: "0", ...more });
		await dispatch(canvas(), event as unknown as globalThis.Event);
		return event.defaultPrevented;
	};
	for (const modifier of ["metaKey", "ctrlKey", "altKey"])
		expect(await press({ [modifier]: true }), modifier).toBe(false);
	expect(await press({})).toBe(true);
});
