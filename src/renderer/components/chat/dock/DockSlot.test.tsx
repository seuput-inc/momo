import { parseHTML } from "linkedom";
import { act } from "react";
import { expect, it, vi } from "vitest";
import { I18nProvider } from "../../../lib/i18n";
import { motionMs } from "../../../lib/motion";
import { useSessionStore } from "../../../stores/session";
import { useSubagentsStore } from "../../../stores/subagents";
import { type SessionTab, useTabsStore } from "../../../stores/tabs";
import { useTodoStore } from "../../../stores/todo";
import { useUiStore } from "../../../stores/ui";
import { createDomRoot } from "../../../test-support/dom-fixture";
import { routeCommands } from "../../../test-support/route-commands";
import type * as DockViews from "./WorkspaceDock";

const loaded = vi.hoisted(() => vi.fn());
vi.mock("./WorkspaceDock", async original => {
	loaded();
	return original<typeof DockViews>();
});

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis, { document, window, Event, HTMLElement, Element, Node, IS_REACT_ACT_ENVIRONMENT: true });
const { createRoot } = await import("react-dom/client");
const { DockSlot } = await import("./DockSlot");

it("keeps polling and measuring an empty dock, then shows the work and lets it fade in place", async () => {
	const parent: SessionTab = { id: "parent", status: "ready", kind: "agent", cwd: "/w", unreadDone: false };
	const agent = { id: "a1", index: 0, agent: "task", status: "running", lastUpdate: 0 };
	const getSubagents = vi.fn(async () => ({
		type: "response",
		command: "get_subagents",
		success: true,
		data: { subagents: [{ ...agent, status: "parked" }] },
	}));
	const getJobs = async () => ({ success: true, data: { rows: [] } });
	Reflect.set(window, "omp", { rpc: routeCommands({ getSubagents, getJobs }) });
	useTabsStore.setState({ tabs: [parent], activeTabId: parent.id, bundles: new Map() });
	useSessionStore.setState({ sessionId: "s1", goal: { objective: "Hidden goal" }, isStreaming: true });
	useUiStore.setState({ displayPreferences: { goalStatusInFooter: false } });
	useSubagentsStore.getState().setSnapshots([agent]);
	const { container, root } = createDomRoot(document as unknown as Document, createRoot);
	try {
		await act(async () =>
			root.render(
				<I18nProvider>
					<DockSlot />
				</I18nProvider>,
			),
		);
		const dock = container.querySelector<HTMLElement>("[data-workspace-dock]");
		expect(dock?.childElementCount).toBe(0);
		dock?.style.setProperty("--sc-dock-room", "125px");
		await act(async () => {
			document.dispatchEvent(new Event("visibilitychange"));
			await vi.dynamicImportSettled();
		});
		expect(getSubagents).toHaveBeenCalledTimes(1);
		expect(loaded).not.toHaveBeenCalled();

		await act(async () => useSessionStore.setState({ isStreaming: false }));
		await act(() => vi.dynamicImportSettled());
		expect(loaded).toHaveBeenCalledTimes(1);
		expect(dock?.querySelector('[data-island-segment="agents"]')?.textContent).toContain("1 waiting");
		expect(dock?.querySelector("[data-goal-dock]")).toBeNull();

		vi.useFakeTimers();
		await act(async () => useSubagentsStore.getState().setSnapshots([]));
		const leaving = dock?.querySelector("[data-workspace-island]");
		expect(leaving?.getAttribute("aria-hidden")).toBe("true");
		expect(leaving?.textContent).toContain("1 waiting");
		await act(async () => {
			vi.advanceTimersByTime(motionMs("fast"));
		});
		expect(dock?.childElementCount).toBe(0);
		vi.useRealTimers();

		await act(async () => {
			useTabsStore.setState({ tabs: [parent, { ...parent, id: "child", openedBy: parent.id, status: "running" }] });
			useUiStore.setState({ displayPreferences: { goalStatusInFooter: true } });
			useTodoStore.getState().setPhases([{ name: "Plan", tasks: [{ content: "Read", status: "in_progress" }] }]);
		});
		expect(dock?.querySelector('[data-island-segment="sessions"]')).not.toBeNull();
		expect(dock?.querySelector("[data-goal-dock]")?.textContent).toContain("Hidden goal");
		expect(dock?.querySelector('[data-testid="workspace-dock"]')?.textContent).toContain("Read");
		expect(dock?.style.getPropertyValue("--sc-dock-room")).toBe("125px");
	} finally {
		vi.useRealTimers();
		await act(async () => root.unmount());
		container.remove();
		useSessionStore.getState().reset();
		useSubagentsStore.getState().reset();
		useTabsStore.getState().reset();
		useTodoStore.getState().reset();
		useUiStore.setState({ displayPreferences: {} });
	}
});
