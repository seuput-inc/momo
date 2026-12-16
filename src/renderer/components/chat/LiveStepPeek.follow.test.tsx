import { parseHTML } from "linkedom";
import { act } from "react";
import type { Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { I18nProvider } from "../../lib/i18n";
import { type SubagentNode, useSubagentsStore } from "../../stores/subagents";
import { type ToolEntry, toolEntriesState, useToolsStore } from "../../stores/tools";
import { StageFollower } from "./work/stage-follow";
import type { WorkGroupState } from "./work/WorkStatus";

const parsed = parseHTML("<html><body></body></html>");
const { document, window, Event, HTMLElement, Element, Node } = parsed;
// The stage tells a change of its DOM's shape from a MutationObserver's records, as a browser's would.
const { MutationObserver: DomMutationObserver } = parsed as unknown as {
	MutationObserver: typeof globalThis.MutationObserver;
};
/** Every observer still observing, by its target: one left on a stage that left the document leaks it. */
const observing = new Map<object, Node>();
class MutationObserver extends DomMutationObserver {
	override observe(target: Node, options?: MutationObserverInit) {
		observing.set(this, target);
		super.observe(target, options);
	}
	override disconnect() {
		observing.delete(this);
		super.disconnect();
	}
}
const stageObservers = () =>
	[...observing.values()].filter(target => (target as HTMLElement).classList?.contains("omp-live-step-scroll"));
Object.assign(globalThis, {
	document,
	window,
	Event,
	HTMLElement,
	Element,
	Node,
	MutationObserver,
	IS_REACT_ACT_ENVIRONMENT: true,
});
let sequence = 0;
const frames = new Map<number, FrameRequestCallback>();
Object.assign(window, {
	requestAnimationFrame: (callback: FrameRequestCallback) => {
		const id = ++sequence;
		frames.set(id, callback);
		return id;
	},
	cancelAnimationFrame: (id: number) => frames.delete(id),
	omp: { rpc: { command: async () => ({ success: true, data: { messages: [] } }) } },
	matchMedia: () => ({ matches: false, addEventListener() {}, removeEventListener() {} }),
});
const reduceMotion = (matches: boolean) =>
	Object.assign(window, { matchMedia: () => ({ matches, addEventListener() {}, removeEventListener() {} }) });

/**
 * Injected layout: linkedom lays nothing out, so a scroller's extent comes from `geometry`, and the
 * scroll position of an element under test is an accessor that logs each read and write in order.
 */
const geometry = new WeakMap<object, { scrollHeight: number; clientHeight: number }>();
/** The extent of a stage scroller the card mounts during a test, before the test can reach it. */
let stageGeometry: { scrollHeight: number; clientHeight: number } | null = null;
const extent = (element: HTMLElement) =>
	geometry.get(element) ?? (element.classList.contains("omp-live-step-scroll") ? stageGeometry : null);
const positions = new WeakMap<object, number>();
const log: string[] = [];
const names = new WeakMap<object, string>();
const note = (element: object, entry: string) => {
	const name = names.get(element);
	if (name) log.push(`${entry} ${name}`);
};
Object.defineProperties(HTMLElement.prototype, {
	scrollHeight: {
		configurable: true,
		get(this: HTMLElement) {
			note(this, "read");
			return extent(this)?.scrollHeight ?? 0;
		},
	},
	clientHeight: {
		configurable: true,
		get(this: HTMLElement) {
			note(this, "read");
			return extent(this)?.clientHeight ?? 0;
		},
	},
	scrollTop: {
		configurable: true,
		get(this: HTMLElement) {
			note(this, "read");
			return positions.get(this) ?? 0;
		},
		set(this: HTMLElement, next: number) {
			const name = names.get(this);
			if (name) log.push(`write ${name} ${next}`);
			positions.set(this, next);
		},
	},
});
function track(element: HTMLElement, name: string, scrollHeight: number, clientHeight: number, top = 0) {
	names.set(element, name);
	geometry.set(element, { scrollHeight, clientHeight });
	let value = top;
	Object.defineProperty(element, "scrollTop", {
		configurable: true,
		get() {
			note(element, "read");
			return value;
		},
		set(next: number) {
			log.push(`write ${name} ${next}`);
			value = next;
		},
	});
}
/** Counts this element's own subtree queries. */
function countQueries(element: HTMLElement): { count: number } {
	const counter = { count: 0 };
	const query = Element.prototype.querySelectorAll;
	Object.defineProperty(element, "querySelectorAll", {
		configurable: true,
		value(this: HTMLElement, selector: string) {
			counter.count++;
			return query.call(this, selector);
		},
	});
	return counter;
}
async function flush() {
	const pending = [...frames.values()];
	frames.clear();
	await act(async () => {
		for (const callback of pending) callback(0);
	});
}
const writes = () => log.filter(entry => entry.startsWith("write"));

// React DOM must initialize only after the linkedom browser globals exist.
const { createRoot } = await import("react-dom/client");
const { LiveStepPeek } = await import("./LiveStepPeek");

let root: Root;
let container: HTMLElement;
const build: ToolEntry = {
	toolName: "bash",
	args: { command: "bun run build" },
	streamingArgs: "",
	result: undefined,
	isError: false,
	status: "running",
	startTime: 1,
	endTime: null,
};
const numbered = (count: number) => Array.from({ length: count }, (_, index) => `line ${index}`).join("\n");
const output = (text: string) => ({ content: [{ type: "text", text }] });
let lines = 0;
let cardIds = ["build"];
/** One more streamed update: the store changes, and the card commits it at once (no frame in between). */
async function stream(count = 20) {
	lines += count;
	useToolsStore.setState({ partialResults: new Map([["build", output(numbered(lines))]]) });
	await render();
}
async function render(state: WorkGroupState = "running") {
	await act(async () =>
		root.render(
			<I18nProvider>
				<LiveStepPeek thinkingLive={false} toolCallIds={cardIds} state={state} />
			</I18nProvider>,
		),
	);
}
const stageScroller = () => container.querySelector<HTMLElement>(".omp-work-stage .omp-live-step-scroll");
function reactProps(element: HTMLElement): Record<string, (event: object) => void> {
	const key = Object.keys(element).find(name => name.startsWith("__reactProps$"));
	if (!key) throw new Error("react props missing");
	return Reflect.get(element, key);
}
/** Mounts a running build whose stage scroller is 160 px over 1,000 px of output, settled at its end. */
async function mountBuild(): Promise<HTMLElement> {
	lines = 0;
	useToolsStore.setState(toolEntriesState([["build", build]]));
	await stream();
	await flush();
	const stage = container.querySelector<HTMLElement>(".omp-work-stage .omp-live-step-scroll");
	if (!stage) throw new Error("stage missing");
	track(stage, "stage", 1000, 160, 840);
	log.length = 0;
	return stage;
}

beforeEach(() => {
	// Frames stay this file's own (`frames`): the stage's follow is what is counted per frame.
	vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "setInterval", "clearInterval", "Date"] });
	vi.setSystemTime(10_000);
	log.length = 0;
	cardIds = ["build"];
	stageGeometry = null;
	reduceMotion(false);
	container = document.createElement("div") as unknown as HTMLElement;
	document.body.appendChild(container as never);
	root = createRoot(container as unknown as Element);
});
afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
	useToolsStore.getState().reset();
	useSubagentsStore.getState().reset();
	frames.clear();
	vi.useRealTimers();
});

describe("live stage follow", () => {
	it("follows streamed output once a frame, after the commit, never inside it", async () => {
		const stage = await mountBuild();
		await stream();
		await stream();
		await stream();
		// Each commit set the stage's position (and read its extent) right in its layout effect.
		expect(writes()).toEqual([]);
		geometry.set(stage, { scrollHeight: 1200, clientHeight: 160 });
		await flush();
		expect(writes()).toEqual(["write stage 1040"]);
		expect(stage.scrollTop).toBe(1040);
	});

	it("never queries the stage's DOM again while a command streams into it", async () => {
		const stage = await mountBuild();
		const queries = countQueries(stage);
		for (let update = 0; update < 6; update++) {
			await stream();
			await flush();
		}
		// Each update walked every streamed line twice: for a focus mark and for nested scrollers.
		expect(queries.count).toBe(0);
		expect(container.querySelectorAll(".omp-bash-line")).toHaveLength(lines);
	});

	it("leaves a reader who scrolled back where they are, and follows again once they return", async () => {
		const stage = await mountBuild();
		// Following, the browser's scroll anchoring stays off: lines leaving the top must not move the view.
		expect(stage.style.overflowAnchor).toBe("none");
		stage.scrollTop = 300;
		await act(async () => reactProps(stage).onScroll?.({ currentTarget: stage }));
		expect(stage.style.overflowAnchor).toBe("");
		log.length = 0;
		await stream();
		await flush();
		await stream();
		await flush();
		expect(writes()).toEqual([]);
		expect(stage.scrollTop).toBe(300);

		stage.scrollTop = 840;
		await act(async () => reactProps(stage).onScroll?.({ currentTarget: stage }));
		geometry.set(stage, { scrollHeight: 1400, clientHeight: 160 });
		log.length = 0;
		await stream();
		await flush();
		expect(writes()).toEqual(["write stage 1240"]);
		expect(stage.style.overflowAnchor).toBe("none");
	});

	it("keeps following when its own write's scroll event comes after the log grew past it", async () => {
		const stage = await mountBuild();
		geometry.set(stage, { scrollHeight: 1200, clientHeight: 160 });
		await stream();
		await flush();
		expect(writes()).toEqual(["write stage 1040"]);
		// The browser reports that write a frame later, when another 200 px of output already sits below it: the
		// stage is short of its end without the reader having moved it.
		geometry.set(stage, { scrollHeight: 1400, clientHeight: 160 });
		await act(async () => reactProps(stage).onScroll?.({ currentTarget: stage }));
		expect(stage.style.overflowAnchor).toBe("none");
		log.length = 0;
		await stream();
		await flush();
		expect(writes()).toEqual(["write stage 1240"]);
		// The reader's own scroll away from where it wrote still holds the stage.
		stage.scrollTop = 600;
		await act(async () => reactProps(stage).onScroll?.({ currentTarget: stage }));
		geometry.set(stage, { scrollHeight: 1600, clientHeight: 160 });
		log.length = 0;
		await stream();
		await flush();
		expect(writes()).toEqual([]);
		expect(stage.scrollTop).toBe(600);
	});

	it("lets go of a stage that closed: no observer, frame or element of it outlives it", async () => {
		const stage = await mountBuild();
		expect(stageObservers()).toEqual([stage]);
		geometry.set(stage, { scrollHeight: 1200, clientHeight: 160 });
		// An update still waits for its frame when the run ends and the stage folds away.
		await stream();
		await render("complete");
		await act(async () => vi.advanceTimersByTime(1000));
		expect(stage.isConnected).toBe(false);
		expect(stageScroller()).toBeNull();
		expect(stageObservers()).toEqual([]);
		await flush();
		expect(writes()).toEqual([]);
	});

	it("follows the stage again when an agent lane the reader opened gives it back", async () => {
		reduceMotion(true);
		stageGeometry = { scrollHeight: 1000, clientHeight: 160 };
		cardIds = ["build", "task"];
		const scout: SubagentNode = {
			id: "Scout",
			index: 0,
			lastUpdate: 1,
			status: "running",
			agent: "scout",
			parentToolCallId: "task",
		};
		useToolsStore.setState(
			toolEntriesState([
				["build", build],
				["task", { ...build, toolName: "task", args: { tasks: [{ id: "Scout" }] }, startTime: 2 }],
			]),
		);
		useSubagentsStore.getState().setSnapshots([scout]);
		useSubagentsStore
			.getState()
			.surface("Scout")
			.setState(toolEntriesState([["child", { ...build, args: { command: "rg stage" } }]]));
		await stream();
		await flush();
		// The command beside the task keeps the stage; the agent has its lane above it.
		const first = stageScroller();
		if (!first) throw new Error("stage missing");
		expect(first.parentElement?.dataset.tool).toBe("bash");
		names.set(first, "first");
		expect(first.scrollTop).toBe(840);
		// The reader scrolled back in the log before opening the lane.
		first.scrollTop = 300;
		await act(async () => reactProps(first).onScroll?.({ currentTarget: first }));

		await act(async () => container.querySelector<HTMLButtonElement>(".omp-work-card-button")?.click());
		expect(first.isConnected).toBe(false);
		// Only the lane's own surface is followed now; nothing holds the command's stage that left.
		expect(stageObservers().every(target => target.isConnected)).toBe(true);
		expect(stageObservers()).not.toContain(first);

		log.length = 0;
		await act(async () => container.querySelector<HTMLButtonElement>("[data-lane] .omp-live-work-follow")?.click());
		const back = stageScroller();
		if (!back) throw new Error("stage missing");
		expect(back).not.toBe(first);
		expect(back.parentElement?.dataset.tool).toBe("bash");
		// Placed at its newest output before its first paint, and followed from then on.
		expect(back.scrollTop).toBe(840);
		expect(stageObservers()).toEqual([back]);
		names.set(back, "back");
		geometry.set(back, { scrollHeight: 1200, clientHeight: 160 });
		log.length = 0;
		await stream();
		await flush();
		expect(writes()).toEqual(["write back 1040"]);
		expect(log.some(entry => entry.endsWith(" first"))).toBe(false);
	});
});

describe("StageFollower", () => {
	function stageWith(inner: boolean) {
		const stage = document.createElement("div") as unknown as HTMLElement;
		const content = document.createElement("div") as unknown as HTMLElement;
		stage.appendChild(content as never);
		document.body.appendChild(stage as never);
		track(stage, "stage", 1000, 160);
		let box: HTMLElement | null = null;
		if (inner) {
			box = document.createElement("div") as unknown as HTMLElement;
			box.className = "overflow-auto";
			content.appendChild(box as never);
			track(box, "box", 500, 256);
		}
		return { stage, content, box };
	}

	it("reads every extent before it sets any position, and follows nested scrollers too", () => {
		const { stage } = stageWith(true);
		const follower = new StageFollower(() => true);
		follower.attach(stage);
		follower.settle("newest");
		const firstWrite = log.findIndex(entry => entry.startsWith("write"));
		expect(firstWrite).toBeGreaterThan(0);
		expect(log.slice(firstWrite).every(entry => entry.startsWith("write"))).toBe(true);
		expect(writes().sort()).toEqual(["write box 244", "write stage 840"]);
		follower.dispose();
		stage.remove();
	});

	it("scans the stage again only when its DOM changes shape", () => {
		const { stage, content, box } = stageWith(true);
		const queries = countQueries(stage);
		const follower = new StageFollower(() => true);
		follower.attach(stage);
		follower.settle("newest");
		const scans = queries.count;
		expect(scans).toBeGreaterThan(0);
		// Lines streaming into the nested scroller change nothing a scan finds.
		for (let line = 0; line < 5; line++) box?.appendChild(document.createElement("span") as never);
		follower.settle("newest");
		expect(follower.focus()).toBeNull();
		expect(queries.count).toBe(scans);
		// A focus mark arriving, or the scroller leaving, is found at the next follow.
		const mark = document.createElement("div") as unknown as HTMLElement;
		mark.dataset.liveFocus = "end";
		content.appendChild(mark as never);
		expect(follower.focus()).toBe(mark);
		const afterMark = queries.count;
		expect(afterMark).toBeGreaterThan(scans);
		box?.remove();
		stage.scrollTop = 0;
		log.length = 0;
		follower.settle("newest");
		expect(queries.count).toBeGreaterThan(afterMark);
		expect(writes()).toEqual(["write stage 840"]);
		follower.dispose();
		stage.remove();
	});

	it("scrolls once for any number of requests in a frame", () => {
		const { stage } = stageWith(false);
		const follower = new StageFollower(() => true);
		follower.attach(stage);
		frames.clear();
		follower.request("newest");
		follower.request("newest");
		follower.request("newest");
		expect(frames.size).toBe(1);
		for (const callback of frames.values()) callback(0);
		expect(writes()).toEqual(["write stage 840"]);
		follower.dispose();
		stage.remove();
	});

	it("gives back a waiting follow when the stage turns to a focus mark", () => {
		const { stage } = stageWith(false);
		const follower = new StageFollower(() => true);
		follower.attach(stage);
		frames.clear();
		follower.request("newest");
		expect(frames.size).toBe(1);
		// The card reveals the mark now; the frame would move the stage past it.
		follower.request("focus");
		expect(frames.size).toBe(0);
		follower.dispose();
		stage.remove();
	});

	it("keeps nothing of a stage it let go of", () => {
		const { stage, content } = stageWith(false);
		const mark = document.createElement("div") as unknown as HTMLElement;
		mark.dataset.liveFocus = "end";
		content.appendChild(mark as never);
		const follower = new StageFollower(() => true);
		follower.attach(stage);
		expect(follower.ownScroll(stage)).toBe(false);
		follower.settle("newest");
		expect(follower.focus()).toBe(mark);
		expect(stage.style.overflowAnchor).toBe("none");
		expect(follower.ownScroll(stage)).toBe(true);
		follower.attach(null);
		// The stage's scroll anchoring is its own again, and neither its mark nor its last position is held.
		expect(stage.style.overflowAnchor).toBe("");
		expect(follower.focus()).toBeNull();
		expect(follower.ownScroll(stage)).toBe(false);
		follower.dispose();
		stage.remove();
	});

	it("follows a size change from the ResizeObserver, after the frame's layout, in place of the next frame", () => {
		const observed: Element[] = [];
		let resized: (() => void) | null = null;
		class FakeResizeObserver {
			constructor(callback: () => void) {
				resized = callback;
			}
			observe(target: Element) {
				observed.push(target);
			}
			disconnect() {}
		}
		Object.assign(globalThis, { ResizeObserver: FakeResizeObserver });
		try {
			const { stage, content } = stageWith(false);
			const follower = new StageFollower(() => true);
			follower.attach(stage);
			expect(observed).toEqual([stage, content]);
			frames.clear();
			follower.request("newest");
			expect(frames.size).toBe(1);
			(resized as (() => void) | null)?.();
			expect(writes()).toEqual(["write stage 840"]);
			// The frame it would have waited for is given back.
			expect(frames.size).toBe(0);
			// A stage the reader holds elsewhere is not moved by its content growing.
			const held = new StageFollower(() => false);
			held.attach(stage);
			held.request("newest");
			log.length = 0;
			(resized as (() => void) | null)?.();
			expect(writes()).toEqual([]);
			follower.dispose();
			held.dispose();
			stage.remove();
		} finally {
			Reflect.deleteProperty(globalThis, "ResizeObserver");
		}
	});
});
