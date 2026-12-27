/**
 * The left side's first level (`SidebarRail.tsx`, Orca's app rail): what it holds and in what order, which item names
 * where the window is, Sessions showing and hiding the list (the second level), one tab stop with arrow keys, a page
 * hidden from Customize sidebar staying hidden, and the questions' count staying in view on the rail.
 */

import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import type { Bot, Item } from "../../../../shared/bots";
import { I18nProvider } from "../../../lib/i18n";
import { useBotsStore } from "../../../stores/bots";
import { useSidebarFolds } from "../../../stores/sidebar-folds";
import { useUiStore } from "../../../stores/ui";
import { SidebarNav } from "./SidebarNav";
import { SidebarRail } from "./SidebarRail";
import { resetSidebarCustomizeForTests, SidebarCustomizeHost } from "./sidebar-customize";

const { document, window, Event, HTMLElement, Node } = parseHTML("<html><body></body></html>");
const globals = globalThis as Record<string, unknown>;
globals.document = document;
globals.window = window;
globals.Event = Event;
globals.HTMLElement = HTMLElement;
globals.Node = Node;
globals.IS_REACT_ACT_ENVIRONMENT = true;
globals.requestAnimationFrame = (callback: () => void) => setTimeout(callback, 0);
globals.cancelAnimationFrame = (id: ReturnType<typeof setTimeout>) => clearTimeout(id);

// linkedom tracks no focus: a focus() call moves this, so the roving keys can be followed.
let focused: Element | null = null;
Object.defineProperty(document, "activeElement", { configurable: true, get: () => focused });
(HTMLElement.prototype as unknown as { focus: () => void }).focus = function (this: Element) {
	focused = this;
	this.dispatchEvent(new Event("focus", { bubbles: true }));
	this.dispatchEvent(new Event("focusin", { bubbles: true }));
};

const AT = "2026-11-30T00:00:00.000Z";
const bot: Bot = {
	id: "bot-maple",
	name: "Maple",
	folder: "/work/momo",
	home: "/work/momo/home.jsonl",
	sessions: ["/work/momo/home.jsonl"],
	paused: false,
	model: null,
	autoApprove: false,
	reach: [],
	staleDays: null,
	createdAt: AT,
};
const asking = (n: number): Item => ({
	id: `item-${n}`,
	number: n,
	bot: bot.id,
	session: "/work/momo/home.jsonl",
	title: `Item ${n}`,
	status: "needs_you",
	question: { id: 10 + n, text: `Question ${n}?`, options: ["A", "B"], recommended: 0 },
	links: [],
	createdAt: AT,
	updatedAt: AT,
	events: [{ id: 10 + n, at: AT, actor: "bot", kind: "asked", text: `Question ${n}?` }],
	version: 1,
});

const initialBots = useBotsStore.getState();
const initialNavHidden = useSidebarFolds.getState().navHidden;
let root: Root | null = null;

beforeAll(async () => {
	Object.assign(window, { innerWidth: 1280, innerHeight: 860 });
	// The counts are their own chunks: load them before a frame asserts on them.
	await import("./InboxCount");
	await import("../../board/board-counts");
});

async function mount(navigation = <SidebarRail />): Promise<void> {
	const host = document.createElement("div");
	document.body.appendChild(host);
	root = createRoot(host as unknown as Element);
	await act(async () => {
		root?.render(
			<I18nProvider>
				{navigation}
				<SidebarCustomizeHost />
			</I18nProvider>,
		);
	});
	await act(async () => {
		await new Promise(resolve => setTimeout(resolve, 0));
	});
}

const items = () => [...document.querySelectorAll(".omp-app-rail-slot > button")] as HTMLElement[];
const item = (id: string) => document.querySelector(`[data-app-rail-item="${id}"]`) as HTMLElement | null;
const press = async (element: Element | null) => {
	await act(async () => {
		element?.dispatchEvent(new Event("click", { bubbles: true }));
	});
};
const key = async (element: Element, name: string, shiftKey = false) => {
	const event = new Event("keydown", { bubbles: true, cancelable: true });
	Object.assign(event, { key: name, shiftKey });
	await act(async () => {
		element.dispatchEvent(event);
	});
};

afterEach(async () => {
	await act(async () => root?.unmount());
	root = null;
	document.body.innerHTML = "";
	focused = null;
	resetSidebarCustomizeForTests();
	useBotsStore.setState(initialBots);
	useSidebarFolds.setState({ navHidden: initialNavHidden });
	useUiStore.setState({ destination: "session", sidebarVisible: true });
});

describe("SidebarRail", () => {
	// Every page shown (by default Customize sidebar hides Agents, Schedules and Phone, as the list's cells did).
	beforeEach(() => useSidebarFolds.setState({ navHidden: { agents: false, schedules: false, phone: false } }));

	it("holds Sessions, the pages in the list's order, then Settings and Help at its foot, as one labelled toolbar", async () => {
		await mount();
		const ids = items().map(button => button.getAttribute("data-app-rail-item") ?? "help");
		expect(ids).toEqual([
			"sessions",
			"board",
			"questions",
			"home",
			"agents",
			"schedules",
			"stats",
			"phone",
			"more",
			"settings",
			"help",
		]);
		expect(document.querySelector("nav[data-app-rail]")?.getAttribute("aria-label")).toBe("App navigation");
		const toolbar = document.querySelector('[role="toolbar"]');
		expect(toolbar?.getAttribute("aria-orientation")).toBe("vertical");
		// Every button is named (its tooltip says the same), and the pages keep the marks the list's cells had.
		for (const button of items()) expect(button.getAttribute("aria-label")).toBeTruthy();
		expect(item("board")?.getAttribute("data-sidebar-nav-row")).toBe("board");
		expect(item("settings")?.getAttribute("data-destination")).toBe("settings");
		expect(document.querySelector("[data-sidebar-destinations] button[data-destination='settings']")).not.toBeNull();
	});

	it("names where the window is: Sessions on the sessions, the page's item on a page, Schedules in Settings › Schedules", async () => {
		await mount();
		expect(item("sessions")?.getAttribute("aria-current")).toBe("page");
		await press(item("stats"));
		expect(useUiStore.getState().destination).toBe("insights");
		expect(item("stats")?.getAttribute("aria-current")).toBe("page");
		expect(item("sessions")?.getAttribute("aria-current")).toBeNull();
		await act(async () => useUiStore.getState().openSettings("schedules"));
		expect(item("schedules")?.getAttribute("aria-current")).toBe("page");
		expect(item("settings")?.getAttribute("aria-current")).toBeNull();
		await act(async () => useUiStore.getState().openSettings("general"));
		expect(item("settings")?.getAttribute("aria-current")).toBe("page");
	});

	it("shows and hides the list from Sessions on the sessions, and from a page goes back with the list shown", async () => {
		await mount();
		const sessions = item("sessions") as HTMLElement;
		expect(sessions.getAttribute("aria-expanded")).toBe("true");
		expect(sessions.getAttribute("aria-controls")).toBe("omp-session-list");
		await press(sessions);
		expect(useUiStore.getState().sidebarVisible).toBe(false);
		expect(sessions.getAttribute("aria-expanded")).toBe("false");
		// The rail stays while the list is hidden: a page is still one press away.
		expect(item("agents")).not.toBeNull();
		await press(item("agents"));
		expect(useUiStore.getState().destination).toBe("agents");
		// From a page, Sessions returns and shows the list; it never hides it from there.
		await press(sessions);
		expect(useUiStore.getState().destination).toBe("session");
		expect(useUiStore.getState().sidebarVisible).toBe(true);
	});

	it("is one tab stop whose arrow keys, Home and End move through every item, Help included", async () => {
		await mount();
		const all = items();
		const stops = () => all.filter(button => button.getAttribute("tabindex") === "0");
		expect(stops()).toEqual([item("sessions")]);
		const toolbar = document.querySelector('[role="toolbar"]') as HTMLElement;
		all[0].focus();
		await key(all[0], "ArrowDown");
		expect(document.activeElement).toBe(item("board"));
		await key(document.activeElement as HTMLElement, "End");
		expect(document.activeElement).toBe(all.at(-1));
		expect(document.activeElement?.getAttribute("aria-haspopup")).toBe("menu");
		await key(document.activeElement as HTMLElement, "ArrowDown");
		expect(document.activeElement).toBe(item("sessions"));
		await key(document.activeElement as HTMLElement, "ArrowUp");
		expect(document.activeElement).toBe(all.at(-1));
		// The tab stop follows the last item the focus was on.
		expect(stops()).toEqual([all.at(-1)]);
		expect(toolbar).not.toBeNull();
	});

	it.each([
		["rail", "60px", "80px"],
		["list", "20px", "120px"],
	] as const)("anchors Shift+F10 at the page button in the %s", async (view, left, top) => {
		await mount(view === "rail" ? <SidebarRail /> : <SidebarNav />);
		const stats = document.querySelector('[data-sidebar-nav-row="stats"]')!;
		Object.assign(stats, { getBoundingClientRect: () => ({ left: 20, right: 60, top: 80, bottom: 120 }) });
		await key(stats, "F10", true);
		const menu = document.querySelector<HTMLElement>('[role="menu"]')!;
		expect([menu.style.left, menu.style.top]).toEqual([left, top]);
	});

	it("leaves out a page hidden from Customize sidebar, and its right click hides one", async () => {
		useSidebarFolds.setState({ navHidden: { agents: false, schedules: false, phone: true } });
		await mount();
		expect(item("phone")).toBeNull();
		await act(async () => {
			const event = new Event("contextmenu", { bubbles: true, cancelable: true });
			Object.defineProperties(event, { clientX: { value: 20 }, clientY: { value: 40 } });
			item("stats")?.dispatchEvent(event);
		});
		const hide = [...document.querySelectorAll('[role="menuitem"]')].find(entry =>
			entry.textContent?.includes("Hide"),
		);
		await press(hide ?? null);
		expect(useSidebarFolds.getState().navHidden.stats).toBe(true);
		expect(item("stats")).toBeNull();
	});

	it("opens hidden destinations and Customize sidebar through More, leaving Help for help actions", async () => {
		useSidebarFolds.setState({ navHidden: { stats: true } });
		await mount();
		const more = item("more")!;
		expect(more.getAttribute("aria-label")).toBe("More");
		expect(more.getAttribute("aria-haspopup")).toBe("menu");
		// linkedom does not implement :focus-visible.
		const matches = more.matches.bind(more);
		vi.spyOn(more, "matches").mockImplementation(selector => selector === ":focus-visible" || matches(selector));
		await act(async () => more.focus());
		expect([...document.querySelectorAll('[role="tooltip"]')].map(tooltip => tooltip.textContent)).toContain("More");
		const entry = (label: string) =>
			[...document.querySelectorAll('[role="menuitem"]')].find(row => row.textContent?.startsWith(label)) ?? null;
		await press(items().at(-1)!);
		expect(entry("Keyboard shortcuts")).toBeTruthy();
		expect(entry("Customize sidebar…")).toBeNull();
		await key(document.activeElement!, "Escape");
		await press(more);
		expect(more.getAttribute("aria-expanded")).toBe("true");
		expect(item("stats")).toBeNull();
		await press(entry("Stats"));
		expect(useUiStore.getState().destination).toBe("insights");
		await press(more);
		await press(entry("Customize sidebar…"));
		expect(document.querySelector('[role="menu"]')).toBeNull();
		expect(document.querySelector('[role="dialog"] [data-sidebar-pins]')).toBeTruthy();
	});

	it("keeps the questions waiting counted on the rail, on a page and with the list hidden alike", async () => {
		const command = vi.fn(async () => structuredClone({ bots: [bot], items: [asking(1), asking(2)] }));
		useBotsStore.setState({ state: { bots: [bot], items: [asking(1), asking(2)] }, command } as never);
		useUiStore.setState({ sidebarVisible: false, destination: "insights" });
		await mount();
		const badge = document.querySelector('[data-rail-badge="questions"]');
		expect(badge?.textContent).toBe("2");
		expect(badge?.getAttribute("aria-hidden")).toBe("true");
		// The button keeps its name; the count is its description.
		const questions = item("questions") as HTMLElement;
		expect(questions.getAttribute("aria-label")).toBe("Questions");
		const described = document.getElementById(questions.getAttribute("aria-describedby") ?? "");
		expect(described?.textContent).toBe("2 unanswered");
	});
});
