import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, onTestFinished, vi } from "vitest";
import { TERMINAL_OUTPUT_BUDGET, TERMINAL_POLL_MAX_WAIT_MS } from "../../../shared/terminal-types";
import { quietBots } from "../../dev-harness/fixture-quiet-bot";
import { resetShellModeForTests } from "../../hooks/use-shell-mode";
import { FILE_DRAG_TYPE } from "../../lib/file-drag";
import { I18nProvider, translate } from "../../lib/i18n";
import { WRITE_CHECK_MS } from "../../lib/terminal-poll";
import { useBotsStore } from "../../stores/bots";
import { useTabsStore } from "../../stores/tabs";
import { useTerminalCommandsStore } from "../../stores/terminal-commands";
import { dispatch } from "../../test-support/dom-fixture";
import { TerminalCommandsDialog } from "./TerminalCommandsDialog";
import { type TerminalMount, TerminalPanel, TerminalViewport } from "./TerminalPanel";

const { document, window, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis, {
	document,
	window,
	HTMLElement,
	Element,
	Node,
	IS_REACT_ACT_ENVIRONMENT: true,
	requestAnimationFrame: (callback: () => void) => setTimeout(callback, 0),
});
let root: Root | undefined;
let container: HTMLElement;
afterEach(async () => {
	await act(async () => root?.unmount());
	container?.remove();
	root = undefined;
	useTabsStore.setState({ tabs: [], activeTabId: null });
	vi.useRealTimers();
	vi.unstubAllGlobals();
});
async function mount(element: React.ReactNode) {
	container = document.createElement("div") as unknown as HTMLElement;
	document.body.appendChild(container as never);
	root = createRoot(container);
	await act(async () => root?.render(<I18nProvider>{element}</I18nProvider>));
}
describe("TerminalPanel", () => {
	it("labels saved folders on the terminal's host and keeps the real path when updating a command", async () => {
		const { state } = useBotsStore.getState();
		const { commands, save } = useTerminalCommandsStore.getState();
		onTestFinished(() => {
			useBotsStore.setState({ state });
			useTerminalCommandsStore.setState({ commands, save });
		});
		const folder = "/fixture/.momo/bots/모모-2";
		const bot = { ...quietBots("/sessions/home.jsonl", true)[0]!, name: "모모", folder };
		useBotsStore.setState({ state: { ...state, bots: [bot, { ...bot, device: "host", name: "Peer" }] } });
		const build = { id: "build", label: "Build", command: "bun run build", folder };
		const other = { ...build, id: "other", folder: "/code/모모-2" };
		const write = vi.fn().mockResolvedValue(undefined);
		useTerminalCommandsStore.setState({ commands: [build, other], save: write });
		await mount(<TerminalCommandsDialog device="host" folder={folder} onClose={vi.fn()} open />);
		const [first, second] = document.querySelectorAll("[data-terminal-commands] li");
		expect(first.textContent).toContain("Peer");
		expect(first.textContent).not.toContain("모모-2");
		expect(second.textContent).toContain("모모-2");
		await dispatch(first.querySelector('[aria-label="Edit Build"]')!, new window.Event("click", { bubbles: true }));
		await dispatch(document.querySelector("form")!, new window.Event("submit", { bubbles: true, cancelable: true }));
		expect(write).toHaveBeenCalledWith([build, other]);
	});
	it("runs a paired host's tab on the host's terminals through the same request, its shells asked by tab", async () => {
		const request = vi.fn().mockRejectedValue(new Error("Host offline"));
		const shells = vi.fn().mockResolvedValue([]);
		Reflect.set(window, "omp", {
			terminal: { request, shells },
			prefs: { get: vi.fn().mockResolvedValue(undefined) },
		});
		useTabsStore.setState({
			activeTabId: "remote",
			tabs: [{ id: "remote", cwd: "/host", status: "ready", kind: "agent", device: "host", unreadDone: false }],
		});
		await mount(<TerminalPanel />);
		expect(request).toHaveBeenCalledWith("remote", { action: "list", offsets: {} });
		expect(shells).toHaveBeenCalledWith("remote");
		expect(container.textContent).toContain("Host offline");
	});
	it("streams into xterm, forwards input, and disposes rendering without killing the shell", async () => {
		vi.useFakeTimers();
		const snapshot = { id: "term", output: "momo-term\r\n", offset: 14, exited: false };
		const request = vi.fn().mockResolvedValue([snapshot]);
		Reflect.set(window, "omp", { terminal: { request } });
		vi.stubGlobal(
			"ResizeObserver",
			class {
				observe() {}
				disconnect() {}
			},
		);
		vi.stubGlobal(
			"MutationObserver",
			class {
				observe() {}
				disconnect() {}
			},
		);
		const data = { callback: (_value: string) => {} };
		const dispose = vi.fn();
		const write = vi.fn();
		const view: TerminalMount = {
			terminal: {
				cols: 80,
				rows: 24,
				options: {},
				write,
				onData: callback => {
					data.callback = callback;
					return { dispose: vi.fn() };
				},
				focus: vi.fn(),
				clear: vi.fn(),
				getSelection: () => "",
				dispose,
				attachCustomKeyEventHandler: vi.fn(),
			},
			fit: vi.fn(),
		};
		const handle = { current: null };
		await mount(
			<TerminalViewport
				tabId="tab"
				id="term"
				onStatus={vi.fn()}
				onError={vi.fn()}
				mount={() => view}
				handle={handle}
			/>,
		);
		expect(write).toHaveBeenCalledWith("momo-term\r\n", expect.any(Function));
		// A desktop window reads as a phone does: one long poll held by the host, never a timer loop.
		expect(request).toHaveBeenCalledWith("tab", {
			action: "list",
			offsets: { term: 0 },
			waitMs: TERMINAL_POLL_MAX_WAIT_MS,
			budget: TERMINAL_OUTPUT_BUDGET,
		});
		data.callback("echo hello\r");
		expect(request).toHaveBeenCalledWith("tab", { action: "write", id: "term", data: "echo hello\r" });
		await act(async () => root?.unmount());
		root = undefined;
		expect(dispose).toHaveBeenCalledOnce();
		expect(request.mock.calls.some(([, operation]) => operation.action === "close")).toBe(false);
	});
	it("sends a same-tick burst of input in typed order, one write at a time", async () => {
		vi.useFakeTimers();
		for (const Observer of ["ResizeObserver", "MutationObserver"])
			vi.stubGlobal(
				Observer,
				class {
					observe() {}
					disconnect() {}
				},
			);
		const snapshot = { id: "term", output: "", offset: 0, exited: false };
		const writes: string[] = [];
		const answers: Array<() => void> = [];
		const request = vi.fn((_tabId: string, operation: { action: string; data?: string }) => {
			if (operation.action !== "write") return Promise.resolve([snapshot]);
			writes.push(operation.data ?? "");
			return new Promise(resolve => answers.push(() => resolve(null)));
		});
		Reflect.set(window, "omp", { terminal: { request } });
		const data = { callback: (_value: string) => {} };
		const view: TerminalMount = {
			terminal: {
				cols: 80,
				rows: 24,
				options: {},
				write: vi.fn(),
				onData: callback => {
					data.callback = callback;
					return { dispose: vi.fn() };
				},
				focus: vi.fn(),
				clear: vi.fn(),
				getSelection: () => "",
				dispose: vi.fn(),
				attachCustomKeyEventHandler: vi.fn(),
			},
			fit: vi.fn(),
		};
		const screen = (
			<TerminalViewport
				tabId="tab"
				id="term"
				onStatus={vi.fn()}
				onError={vi.fn()}
				mount={() => view}
				handle={{ current: null }}
			/>
		);
		await mount(screen);
		for (const key of ["c", "l", "e", "a", "r", "\r"]) data.callback(key);
		expect(writes).toEqual(["c"]);
		answers.shift()?.();
		await act(async () => {});
		expect(writes).toEqual(["c", "lear\r"]);
		answers.shift()?.();
		await act(async () => {});
		expect(writes.join("")).toBe("clear\r");

		// The line is the PTY's, not the screen's: a screen mounted again while `a` is in flight queues `c` behind `b`.
		data.callback("a");
		data.callback("b");
		await act(async () => root?.unmount());
		container.remove();
		await mount(screen);
		data.callback("c");
		expect(writes.slice(2)).toEqual(["a"]);
		answers.shift()?.();
		await act(async () => {});
		expect(writes.slice(2)).toEqual(["a", "bc"]);
		answers.shift()?.();
		await act(async () => {});
		expect(writes.slice(2).join("")).toBe("abc");
	});
	it("starts clean after a replay past the cut and asks for a redraw only while the screen stays blank", async () => {
		vi.useFakeTimers();
		for (const Observer of ["ResizeObserver", "MutationObserver"])
			vi.stubGlobal(
				Observer,
				class {
					observe() {}
					disconnect() {}
				},
			);
		const redraws: string[] = [];
		for (const screen of ["", "htop  CPU 12%"]) {
			let lists = 0;
			const request = vi.fn(async (_tabId: string, operation: { action: string }) => {
				if (operation.action === "redraw") redraws.push(screen);
				if (operation.action === "list") lists += 1;
				const first = lists === 1 && operation.action === "list";
				return [{ id: "term", output: first ? "\u001b[2;1H" : "", offset: 9, exited: false, gap: first }];
			});
			Reflect.set(window, "omp", { terminal: { request } });
			const reset = vi.fn();
			const view: TerminalMount = {
				terminal: {
					cols: 80,
					rows: 2,
					options: {},
					write: (_data: string | Uint8Array, done?: () => void) => done?.(),
					onData: () => ({ dispose: vi.fn() }),
					focus: vi.fn(),
					clear: vi.fn(),
					getSelection: () => "",
					dispose: vi.fn(),
					attachCustomKeyEventHandler: vi.fn(),
					reset,
					buffer: {
						active: {
							viewportY: 0,
							getLine: (row: number) => ({ translateToString: () => (row === 1 ? screen : "") }),
						},
					} as unknown as TerminalMount["terminal"]["buffer"],
				},
				fit: vi.fn(),
			};
			await mount(
				<TerminalViewport
					tabId="tab"
					id="term"
					onStatus={vi.fn()}
					onError={vi.fn()}
					mount={() => view}
					handle={{ current: null }}
				/>,
			);
			await act(async () => {
				await vi.advanceTimersByTimeAsync(500);
			});
			expect(reset).toHaveBeenCalledOnce();
			await act(async () => root?.unmount());
			root = undefined;
		}
		expect(redraws).toEqual([""]);
	});
	it("replaces a screen whose parser stuck with a new one that replays from the start, leaving the PTY running", async () => {
		vi.useFakeTimers();
		for (const Observer of ["ResizeObserver", "MutationObserver"])
			vi.stubGlobal(
				Observer,
				class {
					observe() {}
					disconnect() {}
				},
			);
		const request = vi.fn(async (_tabId: string, operation: { action: string; offsets?: Record<string, number> }) => [
			{ id: "term", output: operation.offsets?.term === 0 ? "frame" : "", offset: 5, exited: false },
		]);
		Reflect.set(window, "omp", { terminal: { request } });
		const screens: Array<{ disposed: number; writes: string[] }> = [];
		const mountScreen = (): TerminalMount => {
			const screen = { disposed: 0, writes: [] as string[] };
			screens.push(screen);
			// The first screen's parser is stuck: it calls back for nothing, the probe included.
			const stuck = screens.length === 1;
			return {
				terminal: {
					cols: 80,
					rows: 24,
					options: {},
					write: (data: string | Uint8Array, done?: () => void) => {
						screen.writes.push(String(data));
						if (!stuck) done?.();
					},
					onData: () => ({ dispose: vi.fn() }),
					focus: vi.fn(),
					clear: vi.fn(),
					getSelection: () => "",
					dispose: () => {
						screen.disposed += 1;
					},
					attachCustomKeyEventHandler: vi.fn(),
				},
				fit: vi.fn(),
			};
		};
		await mount(
			<TerminalViewport
				tabId="tab"
				id="term"
				onStatus={vi.fn()}
				onError={vi.fn()}
				mount={mountScreen}
				handle={{ current: null }}
			/>,
		);
		await act(async () => {
			await vi.advanceTimersByTimeAsync(2 * WRITE_CHECK_MS);
		});
		expect(screens).toHaveLength(2);
		expect(screens[0].writes).toEqual(["frame", ""]);
		expect(screens[0].disposed).toBe(1);
		expect(screens[1].writes).toEqual(["frame"]);
		expect(request.mock.calls.some(([, operation]) => ["close", "restart"].includes(operation.action))).toBe(false);
	});
	it("shows an actionable startup error instead of an endless loading state", async () => {
		Reflect.set(window, "omp", {
			terminal: {
				request: vi
					.fn()
					.mockRejectedValue(
						new Error("Error invoking remote method 'terminal:request': Error: Stock PTY unavailable"),
					),
				shells: vi.fn().mockResolvedValue([]),
			},
			prefs: { get: vi.fn().mockResolvedValue(undefined) },
		});
		useTabsStore.setState({
			activeTabId: "local",
			tabs: [{ id: "local", cwd: "/project", status: "ready", kind: "agent", unreadDone: false }],
		});
		await mount(<TerminalPanel />);
		expect(container.textContent).toContain(translate("panel.terminal.failed"));
		// The detail drops Electron's IPC wrapper.
		expect(container.textContent).toContain("Stock PTY unavailable");
		expect(container.textContent).not.toContain("Error invoking remote method");
		expect(container.textContent).toContain("Retry");
		expect(container.textContent).not.toContain("Starting your shell");
	});
});

const { terminals } = vi.hoisted(() => ({
	terminals: [] as Array<{
		options: { fontSize?: number };
		cols: number;
		rows: number;
		resize: (cols: number, rows: number) => void;
		data: (value: string) => void;
		focus: ReturnType<typeof vi.fn>;
	}>,
}));
vi.mock("@xterm/xterm", () => ({
	Terminal: class {
		cols = 80;
		rows = 24;
		options: { fontSize?: number };
		data: (value: string) => void = () => {};
		resize = vi.fn((cols: number, rows: number) => {
			this.cols = cols;
			this.rows = rows;
		});
		constructor(options: { fontSize?: number }) {
			this.options = { ...options };
			terminals.push(this);
		}
		loadAddon() {}
		open() {}
		write(_data: string, done?: () => void) {
			done?.();
		}
		onData(callback: (value: string) => void) {
			this.data = callback;
			return { dispose() {} };
		}
		focus = vi.fn();
		clear() {}
		getSelection() {
			return "";
		}
		dispose() {}
		attachCustomKeyEventHandler() {}
	},
}));
vi.mock("@xterm/addon-fit", () => ({
	FitAddon: class {
		fit() {}
	},
}));
vi.mock("@xterm/addon-search", () => ({ SearchAddon: class {} }));
vi.mock("@xterm/addon-web-links", () => ({ WebLinksAddon: class {} }));

describe("TerminalPanel on a phone", () => {
	const snapshot = (extra: Record<string, unknown> = {}) => ({
		id: "term",
		output: "",
		offset: 0,
		exited: false,
		...extra,
	});

	function phone(answer: (operation: Record<string, unknown>) => unknown) {
		vi.stubGlobal("getComputedStyle", () => ({ getPropertyValue: () => "" }));
		vi.useFakeTimers();
		terminals.length = 0;
		document.documentElement.dataset.platform = "web";
		Object.assign(window, {
			matchMedia: (query: string) => ({
				matches: query.includes("max-width: 599px") || query.includes("pointer: coarse"),
				addEventListener: () => {},
				removeEventListener: () => {},
			}),
			location: { search: "" },
		});
		resetShellModeForTests();
		for (const name of ["clientWidth", "clientHeight"])
			Object.defineProperty(HTMLElement.prototype, name, { configurable: true, get: () => 400 });
		vi.stubGlobal(
			"ResizeObserver",
			class {
				observe() {}
				disconnect() {}
			},
		);
		vi.stubGlobal(
			"MutationObserver",
			class {
				observe() {}
				disconnect() {}
			},
		);
		const request = vi.fn(async (_tab: string, operation: Record<string, unknown>) => answer(operation));
		Reflect.set(window, "omp", {
			terminal: { request, shells: vi.fn().mockResolvedValue([]) },
			prefs: { get: vi.fn().mockResolvedValue(undefined) },
		});
		useTabsStore.setState({
			activeTabId: "tab",
			tabs: [{ id: "tab", cwd: "/p", status: "ready", kind: "agent", unreadDone: false }],
		});
		return request;
	}

	const settle = () =>
		act(async () => {
			await vi.dynamicImportSettled();
			await vi.advanceTimersByTimeAsync(0);
		});
	const press = (selector: string, type = "pointerdown") =>
		act(async () => {
			container.querySelector(selector)?.dispatchEvent(new window.Event(type, { bubbles: true, cancelable: true }));
		});
	const operations = (request: { mock: { calls: Array<[string, Record<string, unknown>]> } }, action: string) =>
		request.mock.calls.map(([, operation]) => operation).filter(operation => operation.action === action);

	afterEach(() => {
		delete document.documentElement.dataset.platform;
		resetShellModeForTests();
	});

	it("its session tabs are one tab stop, and the arrows switch the session", async () => {
		phone(operation =>
			operation.action === "list" && operation.waitMs
				? new Promise(() => {})
				: [snapshot(), snapshot({ id: "second" }), snapshot({ id: "third" })],
		);
		await mount(<TerminalPanel />);
		await settle();
		const tabs = () => Array.from(container.querySelectorAll("[role=tab]")) as HTMLElement[];
		const stops = () => tabs().map(tab => tab.getAttribute("tabindex"));
		expect(stops()).toEqual(["0", "-1", "-1"]);
		const key = (target: HTMLElement, name: string) =>
			act(async () => {
				const event = new window.Event("keydown", { bubbles: true, cancelable: true });
				Object.defineProperty(event, "key", { value: name });
				target.dispatchEvent(event);
			});
		await key(tabs()[0] as HTMLElement, "ArrowRight");
		expect(stops()).toEqual(["-1", "0", "-1"]);
		expect(tabs()[1]?.getAttribute("aria-selected")).toBe("true");
		await key(tabs()[1] as HTMLElement, "End");
		expect(stops()).toEqual(["-1", "-1", "0"]);
		await key(tabs()[2] as HTMLElement, "ArrowRight");
		expect(stops()).toEqual(["0", "-1", "-1"]);
		// Each switch mounted a new shell; none took focus from the tab the arrows are on.
		await settle();
		expect(terminals.length).toBeGreaterThan(1);
		expect(terminals.slice(1).every(terminal => terminal.focus.mock.calls.length === 0)).toBe(true);
		expect(terminals[0]?.focus).toHaveBeenCalled();
	});

	it("holds only tabs in its tab list, and Delete on a focused tab closes it and focuses the one that took its place", async () => {
		let open = ["first", "second", "third"];
		const request = phone(operation => {
			if (operation.action === "list" && operation.waitMs) return new Promise(() => {});
			if (operation.action === "close") open = open.filter(id => id !== operation.id);
			// Each shell sits at its prompt, so a close does not ask.
			return open.map(id => snapshot({ id, busy: false }));
		});
		let focused: Element | null = null;
		vi.spyOn(window.HTMLElement.prototype, "focus").mockImplementation(function (this: HTMLElement) {
			focused = this;
		});
		Object.defineProperty(document, "activeElement", { configurable: true, get: () => focused });
		await mount(<TerminalPanel />);
		await settle();
		const list = container.querySelector("[role=tablist]") as HTMLElement;
		// The close buttons stay for the pointer, out of the tab list's accessibility tree.
		const exposed = Array.from(list.querySelectorAll("button")).filter(
			button => button.getAttribute("role") !== "tab" && button.getAttribute("aria-hidden") !== "true",
		);
		expect(exposed).toEqual([]);
		// Assistive tech keeps a close: the selected session's, after the list (a touch screen reader has no Delete).
		const closeSelected = container.querySelector("[data-tabs-close-selected]");
		expect(closeSelected?.getAttribute("aria-label")).toBe("Close Terminal 1");
		expect(closeSelected?.getAttribute("aria-hidden")).toBeNull();
		const tabs = () => Array.from(list.querySelectorAll("[role=tab]")) as HTMLElement[];
		const key = (target: HTMLElement, name: string) =>
			act(async () => {
				const event = new window.Event("keydown", { bubbles: true, cancelable: true });
				Object.defineProperty(event, "key", { value: name });
				target.dispatchEvent(event);
			});
		await key(tabs()[0] as HTMLElement, "ArrowRight");
		tabs()[1]?.focus();
		await key(tabs()[1] as HTMLElement, "Delete");
		await settle();
		expect(operations(request, "close").map(operation => operation.id)).toEqual(["second"]);
		// The tab after it took its place: selected and focused, so the next key still reaches the list.
		expect(tabs().map(tab => tab.getAttribute("data-terminal-tab"))).toEqual(["first", "third"]);
		expect(tabs()[1]?.getAttribute("aria-selected")).toBe("true");
		expect(focused).toBe(tabs()[1]);
		// The last tab's place goes to the one before it.
		await key(tabs()[1] as HTMLElement, "Delete");
		await settle();
		expect(focused).toBe(tabs()[0]);
		// None left: New terminal takes focus.
		await key(tabs()[0] as HTMLElement, "Delete");
		await settle();
		expect(tabs()).toEqual([]);
		expect(focused).toBe(container.querySelector("[data-terminal-new]"));
	});

	it("gives the surviving terminal focus after a pointer close, and keeps it off the strip", async () => {
		let open = ["first", "second"];
		phone(operation => {
			if (operation.action === "list" && operation.waitMs) return new Promise(() => {});
			if (operation.action === "close") open = open.filter(id => id !== operation.id);
			return open.map(id => snapshot({ id, busy: false }));
		});
		Object.defineProperty(document, "activeElement", { configurable: true, get: () => document.body });
		await mount(<TerminalPanel />);
		await settle();
		const pointerClose = container.querySelector('[role=presentation] button[aria-label="Close Terminal 1"]');
		const before = terminals.length;
		await act(async () => pointerClose?.dispatchEvent(new window.Event("click", { bubbles: true })));
		await settle();
		expect(container.querySelectorAll("[role=tab]")).toHaveLength(1);
		// The shell that took the closed one's place mounted and took focus, so typing reaches it.
		expect(terminals.length).toBeGreaterThan(before);
		expect(terminals.at(-1)?.focus).toHaveBeenCalled();
	});

	it("asks before closing a terminal whose command still runs, and closes it only when the person confirms", async () => {
		let open = ["first", "second"];
		const request = phone(operation => {
			if (operation.action === "list" && operation.waitMs) return new Promise(() => {});
			if (operation.action === "close") open = open.filter(id => id !== operation.id);
			return open.map(id => snapshot({ id, busy: operation.action === "busy" && id === "first" }));
		});
		Object.defineProperty(document, "activeElement", { configurable: true, get: () => document.body });
		// The phone's dialog takes the back gesture (back-layer.ts).
		Reflect.set(window, "history", { pushState: () => {}, back: () => {} });
		await mount(<TerminalPanel />);
		await settle();
		const closeFirst = container.querySelector('[role=presentation] button[aria-label="Close Terminal 1"]');
		await act(async () => closeFirst?.dispatchEvent(new window.Event("click", { bubbles: true })));
		await settle();
		expect(operations(request, "close")).toEqual([]);
		expect(document.body.textContent).toContain("Close a running terminal?");
		const confirm = Array.from(document.querySelectorAll("button")).find(
			button => button.textContent === "Close terminal",
		);
		await act(async () => confirm?.dispatchEvent(new window.Event("click", { bubbles: true })));
		await settle();
		expect(operations(request, "close").map(operation => operation.id)).toEqual(["first"]);
	});

	it("reads with a long poll that carries the offset, one request at a time", async () => {
		let lists = 0;
		const request = phone(operation => {
			if (operation.action === "list" && operation.waitMs) {
				// The first answer has output; the next request is held, as a host with nothing new holds it.
				return lists++ === 0 ? [snapshot({ output: "hi", offset: 2 })] : new Promise(() => {});
			}
			return [snapshot()];
		});
		await mount(<TerminalPanel />);
		await settle();
		await settle();
		const polls = operations(request, "list").filter(operation => operation.waitMs);
		expect(polls).toEqual([
			{ action: "list", offsets: { term: 0 }, waitMs: TERMINAL_POLL_MAX_WAIT_MS, budget: TERMINAL_OUTPUT_BUDGET },
			{ action: "list", offsets: { term: 2 }, waitMs: TERMINAL_POLL_MAX_WAIT_MS, budget: TERMINAL_OUTPUT_BUDGET },
		]);
	});

	it("sends the key bar's keys, with sticky Ctrl applied to the next key from the bar or the soft keyboard", async () => {
		const request = phone(() => [snapshot()]);
		await mount(<TerminalPanel />);
		await settle();
		expect(container.querySelector("[data-terminal-keybar]")).not.toBeNull();
		const written = () => operations(request, "write").map(operation => operation.data);
		await press('[data-terminal-key="esc"]');
		expect(written()).toEqual(["\u001b"]);
		await press('[data-terminal-key="ctrl"]');
		expect(container.querySelector('[data-terminal-key="ctrl"]')?.getAttribute("aria-pressed")).toBe("true");
		await press('[data-terminal-key="up"]');
		await press('[data-terminal-key="up"]', "pointerup");
		expect(written().at(-1)).toBe("\u001b[1;5A");
		expect(container.querySelector('[data-terminal-key="ctrl"]')?.getAttribute("aria-pressed")).toBe("false");
		// Held again, Ctrl applies to the soft keyboard's next key, once.
		await press('[data-terminal-key="ctrl"]');
		await act(async () => terminals[0]?.data("c"));
		expect(written().at(-1)).toBe("\u0003");
		await act(async () => terminals[0]?.data("c"));
		expect(written().at(-1)).toBe("c");
	});

	it("puts the key bar, the toolbar's paste and a dropped path in the same line as typing", async () => {
		const answers: Array<() => void> = [];
		const request = phone(operation => {
			if (operation.action === "write") return new Promise(resolve => answers.push(() => resolve([snapshot()])));
			return operation.action === "list" && operation.waitMs ? new Promise(() => {}) : [snapshot()];
		});
		vi.stubGlobal("navigator", { clipboard: { readText: async () => "P" } });
		await mount(<TerminalPanel />);
		await settle();
		const written = () => operations(request, "write").map(operation => operation.data);
		await act(async () => terminals[0]?.data("t"));
		await press('[data-terminal-key="esc"]');
		await act(async () => {
			container
				.querySelector(`[aria-label="${translate("panel.terminal.paste")}"]`)
				?.dispatchEvent(new window.Event("click", { bubbles: true }));
		});
		await act(async () => {
			const drop = new window.Event("drop", { bubbles: true, cancelable: true });
			Object.defineProperty(drop, "dataTransfer", {
				value: { files: [], types: [FILE_DRAG_TYPE], getData: () => JSON.stringify({ path: "/p/a.txt" }) },
			});
			container.querySelector("[data-terminal-screen]")?.dispatchEvent(drop);
		});
		await settle();
		// Only the first write left; everything after it waits in order.
		expect(written()).toEqual(["t"]);
		await act(async () => answers.shift()?.());
		await settle();
		expect(written()).toEqual(["t", "\u001bP/p/a.txt "]);
		await act(async () => answers.shift()?.());
		await settle();
	});

	it("holds the text size to 50–200 % and applies it to xterm", async () => {
		phone(() => [snapshot()]);
		await mount(<TerminalPanel />);
		await settle();
		await press('[data-terminal-font="larger"]', "click");
		expect(terminals[0]?.options.fontSize).toBe(13);
		await press('[data-terminal-font="reset"]', "click");
		expect(terminals[0]?.options.fontSize).toBe(12);
		for (let step = 0; step < 8; step++) await press('[data-terminal-font="smaller"]', "click");
		expect(container.querySelector('[data-terminal-font="reset"]')?.textContent).toBe("50%");
		expect(terminals[0]?.options.fontSize).toBe(6);
		expect(container.querySelector('[data-terminal-font="smaller"]')?.hasAttribute("disabled")).toBe(true);
		for (let step = 0; step < 20; step++) await press('[data-terminal-font="larger"]', "click");
		expect(container.querySelector('[data-terminal-font="reset"]')?.textContent).toBe("200%");
		expect(terminals[0]?.options.fontSize).toBe(24);
		expect(container.querySelector('[data-terminal-font="larger"]')?.hasAttribute("disabled")).toBe(true);
		// The key bar's own toggle hides the bar and shows it again.
		await press("[data-terminal-keys-toggle]", "click");
		expect(container.querySelector("[data-terminal-keybar]")).toBeNull();
		await press("[data-terminal-keys-toggle]", "click");
		expect(container.querySelector("[data-terminal-keybar]")).not.toBeNull();
	});

	it("draws another viewer's size without resizing it, and takes the size back on request", async () => {
		let lists = 0;
		const request = phone(operation => {
			if (operation.action === "list" && operation.waitMs) {
				return lists++ === 0 ? [snapshot({ lease: "other", cols: 60, rows: 20 })] : new Promise(() => {});
			}
			return [snapshot()];
		});
		await mount(<TerminalPanel />);
		await settle();
		await settle();
		const banner = container.querySelector("[data-terminal-lease]");
		expect(banner?.textContent).toContain(translate("panel.terminal.lease.other"));
		expect(terminals[0]?.resize).toHaveBeenCalledWith(60, 20);
		const resizes = operations(request, "resize").length;
		await press('[data-terminal-font="larger"]', "click");
		expect(operations(request, "resize").length).toBe(resizes);
		await press("[data-terminal-lease-claim]", "click");
		await settle();
		expect(operations(request, "claim")).toEqual([{ action: "claim", id: "term" }]);
		expect(container.querySelector("[data-terminal-lease]")).toBeNull();
		expect(operations(request, "resize").length).toBe(resizes + 1);
	});
});
