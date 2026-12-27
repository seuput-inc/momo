/**
 * CommandPalette contracts: a chat tab offers the same commands as an agent
 * tab, a command that cannot run here renders disabled (and is never the
 * keyboard selection), a row that needs an argument hands its slash form to
 * the composer instead of being dispatched without it, Escape closes the panel
 * wherever focus sits inside it, a failed sidecar command fetch says so with a
 * retry, and Enter never runs a turn-starting command off a partial match.
 */
import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, type Mock, vi } from "vitest";
import type { SessionKind } from "../../../shared/ipc-types";
import type { AvailableCommand } from "../../../shared/rpc-types";
import { translate } from "../../lib/i18n";
import { useHomeRepoStore } from "../../stores/home-repo";
import { useSessionStore } from "../../stores/session";
import { useTabsStore } from "../../stores/tabs";
import { useUiStore } from "../../stores/ui";
import { flushTimeout as flush } from "../../test-support/clock";
import { createDomRoot, dispatch as dispatchInAct, mountWithI18n } from "../../test-support/dom-fixture";
import { CommandPalette } from "./CommandPalette";

const { document, window, Event, CustomEvent, HTMLElement, Node } = parseHTML("<html><body></body></html>");
const globals = globalThis as Record<string, unknown>;
globals.document = document;
globals.window = window;
globals.Event = Event;
globals.CustomEvent = CustomEvent;
globals.HTMLElement = HTMLElement;
globals.Node = Node;
globals.IS_REACT_ACT_ENVIRONMENT = true;
globals.requestAnimationFrame = (callback: () => void) => setTimeout(callback, 0);

const elementPrototype = HTMLElement.prototype as unknown as Record<string, unknown>;
if (typeof elementPrototype.focus !== "function") elementPrototype.focus = () => {};
if (typeof elementPrototype.scrollIntoView !== "function") elementPrototype.scrollIntoView = () => {};
// React-DOM's input-event polyfill (taken because it loads before these
// globals exist) hooks the legacy propertychange API; typing works without it.
if (typeof elementPrototype.attachEvent !== "function") elementPrototype.attachEvent = () => {};
if (typeof elementPrototype.detachEvent !== "function") elementPrototype.detachEvent = () => {};

interface TestElement {
	textContent: string | null;
	className: string;
	getAttribute(name: string): string | null;
	dispatchEvent(event: object): boolean;
	remove(): void;
	querySelector(selector: string): TestElement | null;
	querySelectorAll(selector: string): TestElement[];
}

const ok = (data?: unknown) => ({ type: "response" as const, command: "x", success: true as const, data });
const fail = (error: string) => ({ type: "response" as const, command: "x", success: false as const, error });

/** Takes an argument, so the palette must prefill instead of dispatching. */
const DEPLOY: AvailableCommand = {
	name: "deploy",
	description: "Deploy the build",
	input: { hint: "<environment>" },
	textModeExecutable: true,
};
/** No argument, so the palette dispatches it. */
const HELLO: AvailableCommand = { name: "hello", description: "Say hello", textModeExecutable: true };

let container: HTMLElement;
let root: Root;
let rpc: Record<string, Mock>;
let sidecarCommands: AvailableCommand[];
let prefills: string[];

function onFillComposer(event: unknown): void {
	prefills.push((event as { detail: { text: string } }).detail.text);
}

async function dispatch(target: TestElement, event: Event): Promise<void> {
	await dispatchInAct(target, event);
	await flush();
}

async function click(element: TestElement): Promise<void> {
	await dispatch(element, new Event("click", { bubbles: true, cancelable: true }));
}

async function keyDown(element: TestElement, key: string): Promise<void> {
	const event = new Event("keydown", { bubbles: true, cancelable: true });
	Object.defineProperty(event, "key", { value: key, configurable: true });
	await dispatch(element, event);
}

/** Type into the search field the way React sees it (native setter + input event). */
async function typeQuery(text: string): Promise<void> {
	const input = palette().querySelector("input");
	if (!input) throw new Error("search input not found");
	// React-DOM loads before this file installs the linkedom globals, so it
	// takes its input-event polyfill: it watches the focused field (focusin) and
	// diffs its value on keyup. Set `value` through the prototype accessor so the
	// instance-level tracker sees a change.
	await dispatch(input, new Event("focusin", { bubbles: true }));
	let proto: object | null = Object.getPrototypeOf(input);
	let setter: ((value: string) => void) | undefined;
	while (proto && !setter) {
		setter = Object.getOwnPropertyDescriptor(proto, "value")?.set;
		proto = Object.getPrototypeOf(proto);
	}
	if (setter) setter.call(input, text);
	else Reflect.set(input, "value", text);
	await dispatch(input, new Event("input", { bubbles: true }));
	await dispatch(input, new Event("keyup", { bubbles: true }));
}

/** Press a key in the search field (the input owns Enter). */
async function pressInInput(key: string): Promise<void> {
	const input = palette().querySelector("input");
	if (!input) throw new Error("search input not found");
	await keyDown(input, key);
}

function seedTab(kind: SessionKind): void {
	useTabsStore.setState({
		tabs: [{ id: `t-${kind}`, cwd: "/tmp", status: "ready", kind, unreadDone: false }],
		activeTabId: `t-${kind}`,
	});
}

function mount(): Promise<void> {
	useUiStore.setState({ commandPaletteOpen: true });
	({ root, container } = createDomRoot(document, createRoot));
	return mountWithI18n(root, <CommandPalette />);
}

/** The palette renders through the modal portal into document.body, not into the mount container. */
function palette(): TestElement {
	return document.body as unknown as TestElement;
}

function rows(): TestElement[] {
	return palette()
		.querySelectorAll("button")
		.filter(row => row.getAttribute("data-palette-index") !== null);
}

function rowByLabel(label: string): TestElement {
	const row = rows().find(candidate => candidate.textContent?.includes(label));
	if (!row) throw new Error(`row not found: ${label}`);
	return row;
}

/** Index of the highlighted row, or -1 when none is. */
function selectedIndex(): number {
	return rows().findIndex(row => row.getAttribute("data-active") === "true");
}

beforeEach(() => {
	useSessionStore.setState({ status: "ready" });
	sidecarCommands = [];
	prefills = [];
	rpc = {
		getAvailableCommands: vi.fn(async () => ok({ commands: sidecarCommands })),
		prompt: vi.fn(async () => ok()),
	};
	(window as unknown as { omp: { rpc: Record<string, Mock> } }).omp = { rpc };
	window.addEventListener("omp:fill-composer", onFillComposer);
});

afterEach(async () => {
	window.removeEventListener("omp:fill-composer", onFillComposer);
	await act(async () => root?.unmount());
	container?.remove();
	document.body.innerHTML = "";
	useUiStore.setState({ commandPaletteOpen: false });
	useSessionStore.getState().reset();
	useTabsStore.setState({ tabs: [], activeTabId: null });
});

describe("row availability", () => {
	it("renders a terminal-only command disabled, with the reason, and never as the selection", async () => {
		sidecarCommands = [{ name: "terminal-only", description: "Terminal helper", textModeExecutable: false }];
		seedTab("agent");
		await mount();

		const row = rowByLabel("/terminal-only");
		expect(row.getAttribute("disabled")).not.toBeNull();
		expect(row.getAttribute("aria-disabled")).toBe("true");
		expect(row.textContent).toContain(translate("palette.tuiOnly"));

		// Keyboard navigation must never be able to rest on a disabled row.
		expect(selectedIndex()).toBeGreaterThan(-1);
		expect(rows()[selectedIndex()].getAttribute("disabled")).toBeNull();
		await keyDown(rows()[selectedIndex()], "ArrowDown");
		expect(rows()[selectedIndex()].getAttribute("disabled")).toBeNull();
	});

	for (const kind of ["agent", "chat"] as const) {
		it(`keeps the session tree executable in an ${kind} tab`, async () => {
			sidecarCommands = [DEPLOY];
			seedTab(kind);
			await mount();
			for (const label of [translate("cmd.tree")]) {
				const row = rowByLabel(label);
				expect(row.getAttribute("disabled"), label).toBeNull();
				expect(row.getAttribute("aria-disabled"), label).toBe("false");
			}
		});
	}
});

describe("panel keyboard handling", () => {
	/** The modal layer listens on the document, so Escape closes wherever focus sits inside the palette. */
	async function pressEscape(): Promise<void> {
		await keyDown(document as unknown as TestElement, "Escape");
	}

	it("closes on Escape", async () => {
		seedTab("agent");
		await mount();
		expect(useUiStore.getState().commandPaletteOpen).toBe(true);
		await pressEscape();
		expect(useUiStore.getState().commandPaletteOpen).toBe(false);
	});

	it("steps out of a submenu on the first Escape and closes on the second", async () => {
		seedTab("agent");
		await mount();
		await click(rowByLabel(translate("cmd.security")));
		await pressEscape();
		expect(useUiStore.getState().commandPaletteOpen).toBe(true);
		expect(rows().some(row => row.textContent?.includes(translate("cmd.tree")))).toBe(true);
		await pressEscape();
		expect(useUiStore.getState().commandPaletteOpen).toBe(false);
	});

	it("exposes its rows as a listbox the search field drives, like the other pickers", async () => {
		sidecarCommands = [DEPLOY, HELLO];
		seedTab("agent");
		await mount();
		const search = palette().querySelector("input");
		const listboxId = search?.getAttribute("aria-controls");
		expect(listboxId).toBeTruthy();
		const listbox = palette().querySelector('[role="listbox"]');
		expect(listbox?.getAttribute("id")).toBe(listboxId);
		// axe: an ARIA input field (listbox) must have an accessible name.
		expect(listbox?.getAttribute("aria-label")).toBe("Commands");
		expect(rows().every(row => row.getAttribute("role") === "option")).toBe(true);
		const announced = () =>
			rows().find(row => row.getAttribute("id") === search?.getAttribute("aria-activedescendant"));
		expect(announced()).toBe(rows()[selectedIndex()]);
		expect(announced()?.getAttribute("aria-selected")).toBe("true");
		await keyDown(rows()[selectedIndex()], "ArrowDown");
		expect(announced()).toBe(rows()[selectedIndex()]);
		expect(rows().filter(row => row.getAttribute("aria-selected") === "true")).toHaveLength(1);
	});

	it("moves the highlight on a real pointer move, never on a row appearing under a resting pointer", async () => {
		sidecarCommands = [DEPLOY, HELLO];
		seedTab("agent");
		await mount();
		const start = selectedIndex();
		const other = rows().findIndex((_, index) => index !== start);
		const target = rows()[other];
		await dispatch(target, new Event("mouseover", { bubbles: true }));
		await dispatch(target, new Event("mouseenter"));
		expect(selectedIndex()).toBe(start);
		await dispatch(target, new Event("mousemove", { bubbles: true }));
		expect(selectedIndex()).toBe(other);
	});
});

describe("row execution", () => {
	it("fills the composer for a command that needs an argument", async () => {
		sidecarCommands = [DEPLOY];
		seedTab("agent");
		await mount();
		await click(rowByLabel("/deploy"));
		expect(prefills).toEqual(["/deploy "]);
		expect(rpc.prompt).not.toHaveBeenCalled();
		expect(useUiStore.getState().commandPaletteOpen).toBe(false);
	});

	it("dispatches a parameterless command straight to the session", async () => {
		sidecarCommands = [HELLO];
		seedTab("agent");
		await mount();
		await click(rowByLabel("/hello"));
		expect(rpc.prompt).toHaveBeenCalledWith("/hello");
		expect(prefills).toEqual([]);
	});

	it("drills into a submenu row instead of executing anything", async () => {
		seedTab("agent");
		await mount();
		await click(rowByLabel(translate("cmd.security")));
		expect(rpc.prompt).not.toHaveBeenCalled();
		expect(useUiStore.getState().commandPaletteOpen).toBe(true);
		// The top level is replaced by the submenu's own rows.
		expect(rows().some(row => row.textContent?.includes(translate("cmd.tree")))).toBe(false);
		// The chip naming the submenu steps back to the root list.
		const back = palette().querySelector(
			`button[aria-label="${translate("palette.hintBack")}: ${translate("cmd.security")}"]`,
		);
		if (!back) throw new Error("missing the submenu's back chip");
		await click(back);
		expect(rows().some(row => row.textContent?.includes(translate("cmd.tree")))).toBe(true);
	});
});

describe("Enter guard for turn-starting commands", () => {
	it("arms a partially matched prompt on the first Enter and runs it on the second", async () => {
		sidecarCommands = [HELLO];
		seedTab("agent");
		await mount();
		await typeQuery("hell");
		expect(rows()[selectedIndex()]?.getAttribute("data-command-name")).toBe("hello");

		await pressInInput("Enter");
		expect(rpc.prompt).not.toHaveBeenCalled();
		expect(useUiStore.getState().commandPaletteOpen).toBe(true);
		expect(rows()[selectedIndex()]?.textContent).toContain(translate("palette.confirmTurn"));

		await pressInInput("Enter");
		expect(rpc.prompt).toHaveBeenCalledWith("/hello");
	});

	it("runs it on the first Enter when the query names it exactly", async () => {
		sidecarCommands = [HELLO];
		seedTab("agent");
		await mount();
		await typeQuery("/hello");
		await pressInInput("Enter");
		expect(rpc.prompt).toHaveBeenCalledWith("/hello");
	});

	it("runs it on the first Enter after an explicit arrow-key selection", async () => {
		sidecarCommands = [HELLO];
		seedTab("agent");
		await mount();
		await typeQuery("hell");
		await pressInInput("ArrowDown");
		await pressInInput("ArrowUp");
		expect(rows()[selectedIndex()]?.getAttribute("data-command-name")).toBe("hello");
		await pressInInput("Enter");
		expect(rpc.prompt).toHaveBeenCalledWith("/hello");
	});

	it("disarms when the query changes", async () => {
		sidecarCommands = [HELLO];
		seedTab("agent");
		await mount();
		await typeQuery("hell");
		await pressInInput("Enter");
		await typeQuery("hel");
		await pressInInput("Enter");
		expect(rpc.prompt).not.toHaveBeenCalled();
	});
});

describe("sidecar command fetch failure", () => {
	it("surfaces the failure with a retry that clears it", async () => {
		rpc.getAvailableCommands = vi
			.fn()
			.mockResolvedValueOnce(fail("sidecar not ready"))
			.mockResolvedValue(ok({ commands: [DEPLOY] }));
		seedTab("agent");
		await mount();

		// Localized headline first; the raw cause only as the quiet detail line.
		const alert = palette().querySelector('[role="alert"]');
		expect(alert?.querySelector("p")?.textContent).toBe(translate("palette.commandsFailed"));
		expect(alert?.querySelector("[data-error-detail]")?.textContent).toBe("sidecar not ready");
		expect(alert?.querySelector("[title]")?.getAttribute("title")).toBe("sidecar not ready");

		const retry = palette()
			.querySelectorAll("button")
			.find(button => button.textContent?.trim() === translate("common.retry"));
		if (!retry) throw new Error("retry button not found");
		await click(retry);

		expect(rpc.getAvailableCommands).toHaveBeenCalledTimes(2);
		expect(palette().querySelector('[role="alert"]')).toBeNull();
	});
});

describe("omp connecting while the palette is open", () => {
	it("keeps the typed query and fetches the commands again", async () => {
		sidecarCommands = [HELLO];
		useSessionStore.setState({ status: "starting" });
		seedTab("agent");
		await mount();
		await typeQuery("stats");
		expect(rows()[selectedIndex()]?.getAttribute("data-command-name")).toBe("stats");

		await act(async () => useSessionStore.setState({ status: "ready" }));
		await flush();
		expect(rpc.getAvailableCommands).toHaveBeenCalledTimes(1);
		// Enter still runs what was typed, never the unfiltered top row (New session).
		expect(rows()[selectedIndex()]?.getAttribute("data-command-name")).toBe("stats");
	});
});

describe("on the home repo page", () => {
	const node = (path: string, title: string) => ({
		path,
		title,
		blob: path,
		status: "active",
		pinned: false,
		tags: [],
		appliesTo: [],
	});
	const read = vi.fn(async (request: { op: string; path?: string }) =>
		request.op === "search"
			? { op: "search", hasHits: true, hits: [{ path: "b.md", heading: "Order", title: "Second" }] }
			: { op: request.op, path: request.path, blob: "x", markdown: "" },
	);
	const labels = () => rows().map(row => row.getAttribute("data-command-name"));
	const kept = new Map<string, string>();

	beforeEach(() => {
		kept.clear();
		vi.stubGlobal("localStorage", {
			getItem: (key: string) => kept.get(key) ?? null,
			setItem: (key: string, value: string) => void kept.set(key, value),
		});
		(window as unknown as { omp: Record<string, unknown> }).omp.homeRepo = { read };
		useUiStore.setState({ destination: "home" });
		useHomeRepoStore.setState({
			phase: "connected",
			nodes: [node("a.md", "First page"), node("b.md", "Second"), node("c.md", "Third")],
			marks: { favourites: [], recents: ["c.md"] },
		});
	});
	afterEach(() => {
		useHomeRepoStore.getState().reset();
		useUiStore.setState({ destination: "session" });
		vi.unstubAllGlobals();
	});

	it("lists documents, the recent ones first, and opens one without keeping it as a command", async () => {
		seedTab("agent");
		await mount();
		expect(labels()).toEqual(["home-document:c.md", "home-document:a.md", "home-document:b.md"]);
		await typeQuery("first");
		await pressInInput("Enter");
		expect(useHomeRepoStore.getState().path).toBe("a.md");
		expect(useUiStore.getState().commandPaletteOpen).toBe(false);
		expect(kept.has("omp.palette.recent")).toBe(false);
	});

	it("adds documents whose text matches and opens them at the heading that does", async () => {
		seedTab("agent");
		await mount();
		await typeQuery("first");
		await vi.waitFor(async () => {
			await act(async () => flush());
			expect(labels()).toEqual(["home-document:a.md", "home-document:b.md"]);
		});
		await click(rowByLabel("Second"));
		expect(useHomeRepoStore.getState()).toMatchObject({ path: "b.md", heading: "Order" });
	});

	it("narrows by filters in the text and searches for the words beside them", async () => {
		useHomeRepoStore.setState({
			nodes: [
				{ ...node("lessons/a.md", "First page"), tags: ["ime"] },
				{ ...node("decisions/b.md", "Second"), tags: ["ime"] },
				node("lessons/c.md", "Third"),
			],
			marks: { favourites: [], recents: [] },
		});
		seedTab("agent");
		await mount();
		await typeQuery("type:lesson");
		expect(labels()).toEqual(["home-document:lessons/a.md", "home-document:lessons/c.md"]);
		await typeQuery("type:lesson #ime");
		expect(labels()).toEqual(["home-document:lessons/a.md"]);
		read.mockClear();
		await typeQuery("#ime second");
		expect(labels()).toEqual(["home-document:decisions/b.md"]);
		await vi.waitFor(async () => {
			await act(async () => flush());
			expect(read.mock.calls.filter(([request]) => request.op === "search")).toMatchObject([[{ query: "second" }]]);
		});
	});

	it("runs commands after a leading >", async () => {
		seedTab("agent");
		await mount();
		await typeQuery(">");
		expect(labels().some(name => name?.startsWith("home-document:"))).toBe(false);
		await typeQuery(`>${translate("cmd.tree")}`);
		expect(rows()[0]?.textContent).toContain(translate("cmd.tree"));
	});

	it("leaves the palette as it is on every other page", async () => {
		useUiStore.setState({ destination: "session" });
		seedTab("agent");
		await mount();
		expect(labels().some(name => name?.startsWith("home-document:"))).toBe(false);
	});
});
