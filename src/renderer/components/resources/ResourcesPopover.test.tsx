/**
 * The status bar's Resources popover: Memory lists each workspace, its chats and their processes, the app's own and
 * what closed sessions left, read again while it shows; Storage paints the kept measurement, measures when nothing
 * was ever measured, polls while a measurement runs, and lists each worktree's largest entries. Mutating actions require confirmation.
 */
import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { SpaceState } from "../../../shared/ipc-types";
import { resourceUsageFixture, spaceStateFixture } from "../../dev-harness/fixture-resources";
import { I18nProvider } from "../../lib/i18n";
import { useRemoteStore } from "../../stores/remote";
import { setFocusedSessionRuntime } from "../../stores/session-runtime-context";
import { useTabsStore } from "../../stores/tabs";
import { useUiStore } from "../../stores/ui";
import { MemoryPane, memoryParts, momoCpu, sorted } from "./MemoryPane";
import ResourcesPopover from "./ResourcesPopover";
import { StoragePane } from "./StoragePane";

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

/** The one resources channel: `"workspaces"` answers memory, `{ space, scan }` disk space. */
const workspaceUse = vi.fn(async () => resourceUsageFixture());
const space = vi.fn(async (_scan?: boolean): Promise<SpaceState> => spaceStateFixture());
const sessions = {
	act: vi.fn(async () => ({ kind: "ptyClosed" })),
	use: vi.fn(async (view?: unknown) =>
		view === "workspaces" ? workspaceUse() : space((view as { scan?: boolean } | undefined)?.scan === true),
	),
};
Object.assign(window as unknown as Record<string, unknown>, { omp: { sessions } });

let root: Root | null = null;
async function flush(): Promise<void> {
	await act(async () => {
		const { promise, resolve } = Promise.withResolvers<void>();
		setTimeout(resolve, 0);
		await promise;
	});
}
async function mount(node: React.ReactNode): Promise<void> {
	root = createRoot(document.body as unknown as Element);
	await act(async () => root?.render(<I18nProvider>{node}</I18nProvider>));
	await flush();
}
const all = (selector: string) => [...document.body.querySelectorAll(selector)] as unknown as HTMLElement[];
async function click(element: Element | null | undefined): Promise<void> {
	await act(async () => (element as HTMLElement).dispatchEvent(new Event("click", { bubbles: true })));
	await flush();
}

beforeEach(() => {
	vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
});

afterEach(async () => {
	await act(async () => root?.unmount());
	root = null;
	while (document.body.firstChild) document.body.removeChild(document.body.firstChild);
	sessions.act.mockClear();
	workspaceUse.mockClear();
	space.mockClear();
	space.mockImplementation(async () => spaceStateFixture());
	vi.useRealTimers();
});

describe("Resources popover › Memory", () => {
	it("lists workspaces largest first, then the app and closed sessions, and opens to chats and processes", async () => {
		await mount(<MemoryPane />);
		const workspaces = all("[data-resource-workspace]").map(row => row.getAttribute("data-resource-workspace"));
		expect(workspaces).toEqual(["/work/momo", "/Users/me/.omp/wt/momo-settings-dark-mode", "/work/website"]);
		expect(all("[data-resource-app]")).toHaveLength(1);
		expect(all("[data-resource-closed]")).toHaveLength(1);
		expect(document.body.textContent).toContain("/ 16.0 GB");
		expect(all("[data-resource-group]")).toHaveLength(2);
		await click(all("[data-resource-group] button")[0]);
		expect(all("[data-resource-workspace]")).toHaveLength(1);
		await click(all("[data-resource-group] button")[0]);
		expect(all("[data-resource-session]")).toHaveLength(0);
		await click(all("[data-resource-workspace='/work/momo'] button")[0]);
		const chat = all("[data-resource-session]");
		expect(chat).toHaveLength(1);
		expect(chat[0].textContent).toContain("Fix the flaky sidebar test");
		await click(chat[0].querySelector("button"));
		expect(all("[data-resource-process]").map(row => row.getAttribute("data-resource-process"))).toEqual([
			"4101",
			"4122",
			"4130",
		]);
		expect(sessions.act).not.toHaveBeenCalled();
	});

	it("reorders repositories by live CPU and expands registered bot groups", async () => {
		const usage = resourceUsageFixture();
		usage.groups[0].cpuPercent = 80;
		usage.groups[0].bots = true;
		usage.groups[1].cpuPercent = 2;
		workspaceUse.mockResolvedValueOnce(usage);
		await mount(<MemoryPane />);
		expect(all("[data-resource-group]")[0].getAttribute("data-resource-group")).toBe("/work/momo");
		await click(all("button").find(el => el.textContent === "CPU"));
		expect(all("[data-resource-group]")[0].getAttribute("data-resource-group")).toBe("bots");
		await click(all("[data-resource-group='bots'] [data-resource-workspace] button")[0]);
		expect(all("[data-resource-group='bots'] [data-resource-session]")).toHaveLength(1);
	});

	it("splits this computer's RAM into Momo, other and free from the live read, with Momo's CPU", async () => {
		const usage = resourceUsageFixture();
		const GB = 1024 ** 3;
		expect(memoryParts({ totalBytes: 3 * GB, systemBytes: 16 * GB, availableBytes: 5 * GB })).toEqual({
			momo: 3 * GB,
			other: 8 * GB,
			free: 5 * GB,
		});
		// Shared pages can make Momo's sum exceed what is in use: the bar never passes the machine.
		expect(memoryParts({ totalBytes: 20 * GB, systemBytes: 16 * GB, availableBytes: 4 * GB })).toEqual({
			momo: 12 * GB,
			other: 0,
			free: 4 * GB,
		});
		expect(memoryParts({ totalBytes: GB, systemBytes: null })).toBeNull();
		usage.app.cpuPercent = 4;
		usage.closed.cpuPercent = null;
		expect(momoCpu(usage)).toBeCloseTo(4 + usage.workspaces.reduce((n, w) => n + (w.cpuPercent ?? 0), 0));
		workspaceUse.mockResolvedValueOnce(usage);
		await mount(<MemoryPane />);
		expect(all("[data-resources-part]").map(part => part.textContent)).toEqual([
			"Momo 2.9 GB",
			"Other 7.7 GB",
			"Free 5.4 GB",
		]);
		expect(all("[data-resources-cpu]")[0].textContent).toMatch(/^CPU \d+%$/);
		expect(all("[data-resources-breakdown]")[0].textContent).toBe(
			"App 690.0 MB · Agents 2.0 GB · Terminals 236.0 MB",
		);
	});

	it("sorts by name, CPU and memory", async () => {
		const rows = [
			{ name: "beta", cpuPercent: 1, bytes: 30 },
			{ label: "Alpha", cpuPercent: 9, bytes: 10 },
			{ title: "gamma", cpuPercent: null, bytes: 20 },
		];
		expect(sorted(rows, "name").map(r => r.bytes)).toEqual([10, 30, 20]);
		expect(sorted(rows, "cpu").map(r => r.bytes)).toEqual([10, 30, 20]);
		expect(sorted(rows, "memory").map(r => r.bytes)).toEqual([30, 20, 10]);
		await mount(<MemoryPane />);
		await click(all("[data-resource-sort='name']")[0]);
		expect(all("[data-resource-sort='name']")[0].getAttribute("aria-pressed")).toBe("true");
		expect(all("[data-resource-group]").map(g => g.getAttribute("data-resource-group"))).toEqual([
			"/work/momo",
			"/work/website",
		]);
		expect(all("[data-resource-closed], [data-resource-app]").length).toBe(2);
	});

	it("lists a provider CLI chat and goes to its tab; a tab in no window of this one says so", async () => {
		const switchTab = vi.fn(async () => {});
		useTabsStore.setState({
			tabs: [{ id: "tab-2", cwd: "/work/momo", status: "ready", kind: "agent", unreadDone: false }],
			activeTabId: null,
			switchTab,
		} as never);
		const navigated = vi.fn();
		await mount(<MemoryPane onNavigate={navigated} />);
		await click(all("[data-resource-workspace='/Users/me/.omp/wt/momo-settings-dark-mode'] button")[0]);
		const chat = all("[data-resource-session='tab:tab-2']")[0];
		expect(chat.textContent).toContain("Add dark mode to the settings page");
		await click(chat.querySelector("[data-resource-go='tab-2']"));
		expect(switchTab).toHaveBeenCalledWith("tab-2");
		expect(navigated).toHaveBeenCalledTimes(1);
		await click(all("[data-resource-workspace='/work/momo'] button")[0]);
		await click(all("[data-resource-go='tab-1']")[0]);
		expect(switchTab).toHaveBeenCalledTimes(1);
		expect(navigated).toHaveBeenCalledTimes(1);
		useTabsStore.setState({ tabs: [], activeTabId: null });
	});

	it("goes to a terminal: its tab, the Terminal panel on that terminal", async () => {
		const switchTab = vi.fn(async () => {});
		useTabsStore.setState({
			tabs: [{ id: "tab-1", cwd: "/work/momo", status: "ready", kind: "agent", unreadDone: false }],
			activeTabId: null,
			switchTab,
		} as never);
		await mount(<MemoryPane pty />);
		expect(all("[data-resource-pty]").map(row => row.getAttribute("data-resource-pty"))).toEqual([
			"fixture-dev-server",
			"fixture-terminal",
		]);
		await click(all("[data-resource-pty='fixture-terminal'] [data-resource-go='tab-1']")[0]);
		expect(switchTab).toHaveBeenCalledWith("tab-1");
		expect(useUiStore.getState().terminalFocusId).toBe("fixture-terminal");
		expect(useUiStore.getState().panelTab).toBe("terminal");
		useTabsStore.setState({ tabs: [], activeTabId: null });
	});

	it("says whose resources it shows when the focused tab runs on a paired computer", async () => {
		useRemoteStore.setState({
			state: { hosts: [{ deviceId: "pc-b", name: "Office Mac", state: "online" }] } as never,
		});
		useTabsStore.setState({
			tabs: [{ id: "r1", cwd: "/w", status: "ready", kind: "agent", unreadDone: false, device: "pc-b" }],
			activeTabId: "r1",
		});
		setFocusedSessionRuntime("r1");
		await mount(<MemoryPane />);
		const notice = all("[data-resources-remote='pc-b']")[0];
		expect(notice.textContent).toContain("Office Mac");
		expect(all("[data-resources-part]")).toHaveLength(3);
		setFocusedSessionRuntime(null);
		useTabsStore.setState({ tabs: [], activeTabId: null });
		useRemoteStore.getState().reset();
	});

	it("reads again every 2 seconds while it shows", async () => {
		await mount(<MemoryPane />);
		expect(workspaceUse).toHaveBeenCalledTimes(1);
		await act(async () => vi.advanceTimersByTime(2_000));
		await flush();
		expect(workspaceUse).toHaveBeenCalledTimes(2);
	});
});

describe("Resources popover › Storage", () => {
	it("paints the kept measurement with its totals, treemap, worktrees and agent history", async () => {
		await mount(<StoragePane />);
		expect(space).toHaveBeenCalledWith(false);
		expect(space).toHaveBeenCalledTimes(1);
		expect(all("[data-resources-treemap] rect")).toHaveLength(4);
		expect(all("[data-resources-worktree]")).toHaveLength(5);
		const gone = all("[data-resources-worktree][data-status='missing']");
		expect(gone[0].textContent).toContain("Folder is gone");
		expect(all("[data-resources-metric='reclaimable']")[0].textContent).toContain("3.1 GB");
		await click(all("[data-resources-worktree='/work/momo'] button")[0]);
		expect(document.body.textContent).toContain("node_modules");
	});

	it("measures at once when nothing was ever measured, and asks again while it runs", async () => {
		space.mockImplementation(async (scan?: boolean) =>
			scan ? { snapshot: null, scanning: true } : { snapshot: null, scanning: false },
		);
		await mount(<StoragePane />);
		expect(space.mock.calls.map(call => call[0])).toEqual([false, true]);
		expect(document.body.textContent).toContain("Measuring…");
		space.mockImplementation(async () => spaceStateFixture());
		await act(async () => vi.advanceTimersByTime(2_000));
		await flush();
		expect(space.mock.calls.at(-1)?.[0]).toBe(false);
		expect(all("[data-resources-worktree]")).toHaveLength(5);
	});

	it("Measure again starts a new measurement", async () => {
		await mount(<StoragePane />);
		await click(all("[data-resources-scan]")[0]);
		expect(space.mock.calls.at(-1)?.[0]).toBe(true);
	});
});

describe("Resources popover", () => {
	it("switches between Memory and Storage", async () => {
		await mount(<ResourcesPopover />);
		expect(all("[data-resources-memory]")).toHaveLength(1);
		await click(all("[data-resources-tab='pty']")[0]);
		const row = all("[data-resource-pty='fixture-terminal']")[0];
		expect(row.textContent).toContain("4732");
		await click(row.querySelector("[data-resource-close-pty]"));
		expect(sessions.act).not.toHaveBeenCalled();
		await click(all("button").find(el => el.textContent === "End processes"));
		expect(sessions.act).toHaveBeenCalledWith({
			kind: "closePty",
			id: "fixture-terminal",
			incarnation: "fixture-run",
		});
		await click(all("[data-resources-tab='memory']")[0]);
		await click(all("[data-resource-cleanup-link]")[0]);
		expect(all("[data-resources-cleanup]")).toHaveLength(1);
		await click(all("[data-resource-back]")[0]);
		await click(all("[data-resources-tab='storage']")[0]);
		expect(all("[data-resources-storage]")).toHaveLength(1);
		expect(all("[data-resources-memory]")).toHaveLength(0);
	});
});
