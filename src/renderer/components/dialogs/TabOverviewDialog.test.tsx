/** The tab overview's search: the highlight follows the shared listbox model and starts at the top of each query. */

import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { quietBots } from "../../dev-harness/fixture-quiet-bot";
import { I18nProvider, translate } from "../../lib/i18n";
import { useBotsStore } from "../../stores/bots";
import { useTabsStore } from "../../stores/tabs";
import { useUiStore } from "../../stores/ui";
import { TabOverviewDialog } from "./TabOverviewDialog";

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
(globalThis as Record<string, unknown>).requestAnimationFrame = (callback: () => void) => setTimeout(callback, 0);

let root: Root | null = null;

const input = () =>
	document.body.querySelector(`input[aria-label="${translate("tabOverview.search")}"]`) as unknown as Record<
		string,
		unknown
	>;

function propsOf(node: Record<string, unknown>): Record<string, (event: object) => void> {
	const key = Object.getOwnPropertyNames(node).find(name => name.startsWith("__reactProps$"));
	return (key ? node[key] : {}) as Record<string, (event: object) => void>;
}

async function type(value: string): Promise<void> {
	const field = input();
	Object.getOwnPropertyDescriptor(Object.getPrototypeOf(field), "value")?.set?.call(field, value);
	await act(async () => propsOf(field).onChange?.({ target: field, currentTarget: field }));
}

async function key(name: string): Promise<void> {
	await act(async () =>
		propsOf(input()).onKeyDown?.({ key: name, preventDefault() {}, nativeEvent: { isComposing: false, keyCode: 0 } }),
	);
}

const highlighted = () =>
	Array.from(document.body.querySelectorAll('[role="option"]'))
		.filter(row => row.getAttribute("aria-selected") === "true")
		.map(row => (row.textContent ?? "").trim());

beforeEach(async () => {
	vi.useFakeTimers();
	useTabsStore.setState({
		activeTabId: "a",
		tabs: ["alpha", "beta", "gamma"].map(name => ({
			id: name[0] as string,
			cwd: `/work/${name}`,
			status: "ready",
			kind: "agent",
			unreadDone: false,
			title: name,
		})) as never,
	});
	useUiStore.setState({ tabOverviewOpen: true });
	root = createRoot(document.body as unknown as globalThis.Element);
	await act(async () => {
		root?.render(
			<I18nProvider>
				<TabOverviewDialog />
			</I18nProvider>,
		);
	});
});

afterEach(async () => {
	await act(async () => root?.unmount());
	root = null;
	while (document.body.firstChild) document.body.removeChild(document.body.firstChild);
	useUiStore.setState({ tabOverviewOpen: false });
	vi.useRealTimers();
});

describe("TabOverviewDialog search", () => {
	it("shows and finds a paired bot by its current name and keeps its actual folder searchable", async () => {
		const state = useBotsStore.getState().state;
		const folder = "/fixture/.momo/bots/모모-2";
		const bot = { ...quietBots("/sessions/home", true)[0]!, folder, name: "Courier", device: "studio" };
		act(() => {
			useBotsStore.setState({ state: { ...state, bots: [bot] } });
			useTabsStore.setState(s => ({
				tabs: s.tabs.map(tab => (tab.id === "b" ? { ...tab, device: bot.device, cwd: folder } : tab)),
			}));
		});
		try {
			await type("Courier");
			expect(highlighted()[0]).toContain("beta");
			expect(highlighted()[0]).toContain("Courier");
			await type("모모-2");
			expect(highlighted()[0]).toContain("Courier");
			expect(highlighted()[0]).not.toContain("모모-2");
		} finally {
			act(() => useBotsStore.setState({ state }));
		}
	});

	it("keeps a highlight after ↓ on no results, and starts each query at the top match", async () => {
		await key("ArrowDown");
		await key("ArrowDown");
		expect(highlighted()).toHaveLength(1);
		expect(highlighted()[0]).toContain("gamma");

		await type("zzz");
		expect(highlighted()).toEqual([]);
		await key("ArrowDown");
		await type("");
		expect(highlighted()).toHaveLength(1);
		expect(highlighted()[0]).toContain("alpha");

		await key("ArrowDown");
		await type("a");
		expect(highlighted()[0]).toContain("alpha");
	});

	it("shows a tab's name with its automatic title beside it and finds the tab by either", async () => {
		await act(async () => {
			useTabsStore.setState(state => ({
				tabs: state.tabs.map(tab => (tab.id === "b" ? { ...tab, autoTitle: "Fix login bug" } : tab)),
			}));
		});
		const row = [...document.body.querySelectorAll('[role="option"]')].find(entry =>
			(entry.textContent ?? "").includes("beta"),
		);
		expect(row?.querySelector("[data-title-name]")?.textContent).toBe("beta");
		expect(row?.querySelector("[data-title-auto]")?.textContent).toContain("Fix login bug");

		await type("login");
		const shown = [...document.body.querySelectorAll('[role="option"]')].map(entry => entry.textContent ?? "");
		expect(shown).toHaveLength(1);
		expect(shown[0]).toContain("beta");
	});
});
