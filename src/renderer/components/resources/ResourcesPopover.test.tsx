/**
 * The status bar's Resources popover: Memory lists each workspace, its chats and their processes, the app's own and
 * what closed sessions left, read again while it shows; Storage paints the kept measurement, measures when nothing
 * was ever measured, polls while a measurement runs, and lists each worktree's largest entries. Mutating actions require confirmation.
 */
import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, onTestFinished, vi } from "vitest";
import type { MachineResources, SpaceState } from "../../../shared/ipc-types";
import { machineCpuShare, machineResources } from "../../../shared/machine-resources";
import { quietBots } from "../../dev-harness/fixture-quiet-bot";
import { hostResourceUsageFixture, resourceUsageFixture, spaceStateFixture } from "../../dev-harness/fixture-resources";
import { useBotsStore } from "../../stores/bots";
import { useRemoteStore } from "../../stores/remote";
import { setFocusedSessionRuntime } from "../../stores/session-runtime-context";
import { useTabsStore } from "../../stores/tabs";
import { useToastStore } from "../../stores/toast";
import { useUiStore } from "../../stores/ui";
import { flushTimeout as flush } from "../../test-support/clock";
import { mountWithI18n } from "../../test-support/dom-fixture";
import { goToTab, MemoryPane, memoryParts, momoCpu, sorted } from "./MemoryPane";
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

/**
 * The one resources channel: `"workspaces"` answers memory, `{ machine, device, detail }` a paired host at a glance,
 * `{ space, scan }` disk space.
 */
const workspaceUse = vi.fn(async () => resourceUsageFixture());
const hostUse = vi.fn(
	async (_device: string, detail: boolean): Promise<MachineResources | null> =>
		machineResources(hostResourceUsageFixture(), detail),
);
const space = vi.fn(async (_scan?: boolean): Promise<SpaceState> => spaceStateFixture());
const sessions = {
	act: vi.fn(async () => ({ kind: "ptyClosed" })),
	use: vi.fn(async (view?: unknown) =>
		view === "workspaces"
			? workspaceUse()
			: typeof view === "object" && view !== null && "machine" in view
				? hostUse(
						(view as unknown as { device: string }).device,
						(view as unknown as { detail?: boolean }).detail === true,
					)
				: space((view as { scan?: boolean } | undefined)?.scan === true),
	),
};
/** This window's quick terminal lists these terminals (`terminal.request("~scratch", list)`). */
let quickTerminals: string[] = [];
const terminal = {
	request: vi.fn(async (_tabId: string, _operation: unknown) => quickTerminals.map(id => ({ id }))),
};
Object.assign(window as unknown as Record<string, unknown>, { omp: { sessions, terminal } });
/** A switch that shows the tab, as the store's does when no newer switch overtakes it. */
const showing = () => vi.fn(async (id: string) => useTabsStore.setState({ activeTabId: id }));

let root: Root | null = null;
function mount(node: React.ReactNode): Promise<void> {
	root = createRoot(document.body as unknown as Element);
	return mountWithI18n(root, node);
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
	workspaceUse.mockImplementation(async () => resourceUsageFixture());
	hostUse.mockClear();
	terminal.request.mockClear();
	quickTerminals = [];
	useToastStore.setState({ toasts: [] });
	useUiStore.setState({ quickTerminalOpen: false, terminalFocusId: null });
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
		expect(document.body.textContent).toContain("/16 GB");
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

	function botResources() {
		const { state } = useBotsStore.getState();
		const readHost = hostUse.getMockImplementation();
		onTestFinished(() => {
			if (readHost) hostUse.mockImplementation(readHost);
			useBotsStore.setState({ state });
			useRemoteStore.getState().reset();
		});
		const folder = "/fixture/.momo/bots/모모-2";
		const bot = { ...quietBots("/sessions/home.jsonl", true)[0]!, name: "모모", folder };
		const bots = [bot, { ...bot, name: "Peer", device: "pc-b" }];
		useBotsStore.setState({ state: { ...state, bots } });
		useRemoteStore.setState({ state: { hosts: [{ deviceId: "pc-b", state: "online" }] } as never });
		const usage = resourceUsageFixture();
		workspaceUse.mockResolvedValueOnce(usage);
		hostUse.mockImplementation(async (_device, detail) => machineResources(usage, detail));
		return { folder, usage };
	}

	it("shows the selected host's bot in terminal titles, paths and owner labels and keeps custom titles", async () => {
		const { folder, usage } = botResources();
		Object.assign(usage.ptys[0], { cwd: folder, title: "모모-2", ownerLabel: "Build chat" });
		Object.assign(usage.ptys[1], { workspace: folder, ownerLabel: "모모-2", title: "Run 모모-2" });
		await mount(<MemoryPane pty />);
		const shell = () => all("[data-resource-pty='fixture-terminal']")[0];
		expect(shell().getAttribute("title")).toBe("모모");
		expect(shell().textContent).toContain("Build chat · 모모");
		expect(shell().textContent).not.toContain("모모-2");
		await click(all("[data-resources-machine='pc-b'] button")[0]);
		expect(shell().getAttribute("title")).toBe("Peer");
		expect(shell().textContent).toContain("Build chat · Peer");
		expect(shell().textContent).not.toContain("모모-2");
		const other = all("[data-resource-pty='fixture-dev-server']")[0];
		expect(other.textContent).toContain("Run 모모-2");
		expect(other.textContent).toContain("Peer · /work/website");
		expect(other.getAttribute("title")).toBe("/work/website");
		await click(shell().querySelector("[data-resource-close-pty]"));
		expect(all("[data-resource-confirm]")[0].textContent).toContain("Peer · 4732");
	});

	it("uses the picked computer's bot name for folder labels and keeps the actual path for sleep", async () => {
		const { folder, usage } = botResources();
		usage.groups = [{ ...usage.groups[0], key: folder, name: "모모-2", workspaces: [0] }];
		Object.assign(usage.workspaces[0], { path: folder, name: "모모-2", repo: folder, repoName: "모모-2" });
		await mount(<MemoryPane />);
		const labels = () => all(`[data-resource-group='${folder}'] button[aria-expanded]`).map(row => row.textContent);
		expect(labels()).toEqual(["모모", "모모"]);
		expect(all("[data-resource-workspace]")[0].textContent).not.toContain("모모-2");
		await click(all("[data-resources-machine='pc-b'] button")[0]);
		expect(labels()).toEqual(["Peer", "Peer"]);
		await click(all(`[data-resource-sleep='${folder}']`)[0]);
		expect(document.body.textContent).toContain("Put Peer to sleep?");
		await click(all("button").find(el => el.textContent === "Sleep"));
		expect(sessions.act).toHaveBeenCalledWith({ kind: "sleep", path: folder }, "pc-b");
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
		// Footprints can count compressed pages at full size: in use is never less than Momo's (issue #261 read
		// `4.3/16 GB` beside `Momo 7.3 GB`), and the bar never passes the machine.
		expect(memoryParts({ totalBytes: 7 * GB, systemBytes: 16 * GB, availableBytes: 12 * GB })).toEqual({
			momo: 7 * GB,
			other: 0,
			free: 9 * GB,
		});
		expect(memoryParts({ totalBytes: 20 * GB, systemBytes: 16 * GB, availableBytes: 4 * GB })).toEqual({
			momo: 16 * GB,
			other: 0,
			free: 0,
		});
		expect(memoryParts({ totalBytes: GB, systemBytes: null })).toBeNull();
		usage.app.cpuPercent = 4;
		usage.closed.cpuPercent = null;
		expect(momoCpu(usage)).toBeCloseTo(4 + usage.workspaces.reduce((n, w) => n + (w.cpuPercent ?? 0), 0));
		// The machine's row reads Momo's share of all its cores: 148% of one core on 8 is 19%; an older host's, one core's.
		expect(machineCpuShare({ cpuPercent: 148, cpuCores: 8 })).toBe(18.5);
		expect(machineCpuShare({ cpuPercent: 1200, cpuCores: 8 })).toBe(100);
		expect(machineCpuShare({ cpuPercent: 126, cpuCores: null })).toBe(126);
		usage.app.cpuPercent = 4 + 160 - (momoCpu(usage) ?? 0);
		workspaceUse.mockResolvedValueOnce(usage);
		await mount(<MemoryPane />);
		// One row for this computer: Momo's CPU, memory in use of the machine's, what Momo holds; the parts in its tooltip.
		const row = all("[data-resources-machine='local']")[0];
		expect(row.getAttribute("data-state")).toBe("read");
		expect(row.querySelector("[data-resources-cpu]")?.textContent).toBe("20%");
		expect(row.querySelector("[data-resources-cpu]")?.getAttribute("title")).toBe(
			"Share of all 8 cores · 160% of one core",
		);
		expect(row.querySelector("[data-resources-ram]")?.textContent).toBe("10.6/16 GB");
		expect(row.querySelector("[data-resources-momo]")?.textContent).toBe("2.9 GB");
		expect(row.querySelector("button")?.getAttribute("title")).toBe("Momo 2.9 GB · Other 7.7 GB · Free 5.4 GB");
		// Alone, it is nothing to pick.
		expect(row.querySelector("button")?.hasAttribute("aria-pressed")).toBe(false);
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

	it("sorts rows by the name they show: the bots' header and the loose folders' by their labels", async () => {
		const rows = [
			{ name: "zzz", bytes: 1 },
			{ name: "", bytes: 2 },
			{ name: "momo", bytes: 3 },
		];
		const shown = (r: { name: string; bytes: number }) => (r.bytes === 1 ? "Bots" : r.name || "Not in a project");
		expect(sorted(rows, "name", shown).map(r => r.bytes)).toEqual([1, 3, 2]);
		const usage = resourceUsageFixture();
		usage.groups.push(
			{ key: "aaa-bots", name: "zzz", bots: true, workspaces: [0], bytes: 1, cpuPercent: 0 },
			{ key: "loose-folders", name: "", bots: false, workspaces: [1], bytes: 1, cpuPercent: 0 },
		);
		workspaceUse.mockImplementation(async () => usage);
		await mount(<MemoryPane />);
		await click(all("[data-resource-sort='name']")[0]);
		expect(all("[data-resource-group]").map(g => g.getAttribute("data-resource-group"))).toEqual([
			"bots",
			"/work/momo",
			"loose-folders",
			"/work/website",
		]);
	});

	it("offers to give a chat's agent back only while its tab is quiet, never beside a busy one's CPU", async () => {
		const usage = resourceUsageFixture();
		const chat = usage.workspaces.flatMap(w => w.sessions).find(s => s.tag === "tab:tab-2");
		if (!chat) throw new Error("fixture has no provider CLI chat");
		chat.cpuPercent = 103;
		workspaceUse.mockImplementation(async () => structuredClone(usage));
		await mount(<MemoryPane />);
		await click(all("[data-resource-workspace='/Users/me/.omp/wt/momo-settings-dark-mode'] button")[0]);
		expect(all("[data-resource-session='tab:tab-2'] [data-resource-give-back]")).toHaveLength(0);
		chat.quiet = true;
		chat.cpuPercent = 0;
		await act(async () => vi.advanceTimersByTime(2_000));
		await flush();
		expect(all("[data-resource-session='tab:tab-2'] [data-resource-give-back='tab-2']")).toHaveLength(1);
	});

	it("lists a provider CLI chat and goes to its tab; a tab in no window of this one says so", async () => {
		const switchTab = showing();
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

	it("goes to a terminal by main's owner key: its tab's Terminal panel, this window's quick terminal, else says so", async () => {
		const switchTab = showing();
		useTabsStore.setState({
			tabs: [{ id: "tab-1", cwd: "/work/momo", status: "ready", kind: "agent", unreadDone: false }],
			activeTabId: null,
			switchTab,
		} as never);
		const usage = resourceUsageFixture();
		const [own] = usage.ptys;
		usage.ptys = [
			own,
			{ ...own, id: "quick-shell", owner: "7:~scratch", attached: false, bytes: 2 },
			{ ...own, id: "other-window", owner: "99:other-tab", attached: false, bytes: 1 },
		];
		workspaceUse.mockImplementation(async () => usage);
		const navigated = vi.fn();
		await mount(<MemoryPane pty onNavigate={navigated} />);
		const go = (id: string) => all(`[data-resource-pty='${id}'] [data-resource-go]`)[0];
		expect(go("fixture-terminal").getAttribute("data-resource-go")).toBe("7:tab-1");
		expect(all("[data-resource-pty='quick-shell']")[0].textContent).toContain("Quick terminal");

		await click(go("fixture-terminal"));
		expect(switchTab).toHaveBeenCalledWith("tab-1");
		expect(useUiStore.getState().terminalFocusId).toBe("fixture-terminal");
		expect(useUiStore.getState().panelTab).toBe("terminal");
		expect(navigated).toHaveBeenCalledTimes(1);

		// Another window's quick terminal: not in this window's list.
		await click(go("quick-shell"));
		expect(terminal.request).toHaveBeenCalledWith("~scratch", { action: "list", budget: 1 });
		expect(useUiStore.getState().quickTerminalOpen).toBe(false);
		expect(useToastStore.getState().toasts.map(toast => toast.message)).toEqual([
			"That tab is not open in this window.",
		]);
		quickTerminals = ["quick-shell"];
		await click(go("quick-shell"));
		expect(useUiStore.getState().quickTerminalOpen).toBe(true);
		expect(useUiStore.getState().terminalFocusId).toBe("quick-shell");
		expect(navigated).toHaveBeenCalledTimes(2);

		useToastStore.setState({ toasts: [] });
		await click(go("other-window"));
		expect(switchTab).toHaveBeenCalledTimes(1);
		expect(navigated).toHaveBeenCalledTimes(2);
		expect(useToastStore.getState().toasts).toHaveLength(1);
		useTabsStore.setState({ tabs: [], activeTabId: null });
	});

	it("leaves the window to a newer switch that overtook the jump: no Terminal panel, no close", async () => {
		useUiStore.setState({ panelTab: "files", terminalFocusId: null });
		const switchTab = vi.fn(async () => useTabsStore.setState({ activeTabId: "tab-9" }));
		useTabsStore.setState({
			tabs: [
				{ id: "tab-1", cwd: "/work/momo", status: "ready", kind: "agent", unreadDone: false },
				{ id: "tab-9", cwd: "/work/momo", status: "ready", kind: "agent", unreadDone: false },
			],
			activeTabId: null,
			switchTab,
		} as never);
		expect(await goToTab("tab-1", "fixture-terminal")).toBe("superseded");
		expect(useUiStore.getState().terminalFocusId).toBeNull();
		expect(useUiStore.getState().panelTab).toBe("files");
		const navigated = vi.fn();
		await mount(<MemoryPane pty onNavigate={navigated} />);
		await click(all("[data-resource-pty='fixture-terminal'] [data-resource-go]")[0]);
		expect(switchTab).toHaveBeenCalledTimes(2);
		expect(navigated).not.toHaveBeenCalled();
		expect(useToastStore.getState().toasts).toHaveLength(0);
		expect(useUiStore.getState().panelTab).toBe("files");
		useTabsStore.setState({ tabs: [], activeTabId: null });
	});

	it("lists every connected computer, opens on the focused tab's, and acts on a paired host's work there", async () => {
		useRemoteStore.setState({
			state: {
				host: { name: "Desk Mac" },
				hosts: [
					{ deviceId: "pc-b", name: "Office Mac", state: "online" },
					{ deviceId: "pc-c", name: "Old laptop", state: "offline" },
					{ deviceId: "pc-d", name: "Older host", state: "online" },
				],
			} as never,
		});
		useTabsStore.setState({
			tabs: [{ id: "r1", cwd: "/w", status: "ready", kind: "agent", unreadDone: false, device: "pc-b" }],
			activeTabId: "r1",
		});
		setFocusedSessionRuntime("r1");
		// A host of an older release answers nothing: its row shows no figures.
		hostUse.mockImplementation(async (device, detail) =>
			device === "pc-d" ? null : machineResources(hostResourceUsageFixture(), detail),
		);
		await mount(<MemoryPane />);
		const state = (id: string) => all(`[data-resources-machine='${id}']`)[0].getAttribute("data-state");
		expect(all("[data-resources-machine]").map(row => row.getAttribute("data-resources-machine"))).toEqual([
			"local",
			"pc-b",
			"pc-c",
			"pc-d",
		]);
		expect(all("[data-resources-machine='local']")[0].textContent).toContain("Desk Mac");
		expect([state("local"), state("pc-b"), state("pc-c"), state("pc-d")]).toEqual([
			"read",
			"read",
			"offline",
			"unread",
		]);
		const host = all("[data-resources-machine='pc-b']")[0];
		expect(host.querySelector("[data-resources-ram]")?.textContent).toBe("23.5/64 GB");
		expect(all("[data-resources-machine='pc-c']")[0].textContent).toBe("Old laptopOffline");
		expect(all("[data-resources-machine='pc-c'] button")[0].hasAttribute("disabled")).toBe(true);
		expect(all("[data-resources-machine='pc-d'] [data-resources-momo]")[0].textContent).toBe("—");
		// The focused tab's computer is picked: only it is asked for its whole reading.
		expect(host.querySelector("button")?.getAttribute("aria-pressed")).toBe("true");
		expect(hostUse.mock.calls).toEqual([
			["pc-b", true],
			["pc-d", false],
		]);
		expect(all("[data-resource-group]")).toHaveLength(2);
		await click(all("[data-resource-workspace='/work/momo'] button")[0]);
		expect(all("[data-resource-session]")).toHaveLength(1);
		// Its actions run on it: the same confirms, then the request names the computer.
		await click(all("[data-resource-workspace='/work/momo'] [data-resource-sleep]")[0]);
		await click(all("button").find(el => el.textContent === "Sleep"));
		expect(sessions.act).toHaveBeenLastCalledWith({ kind: "sleep", path: "/work/momo" }, "pc-b");
		await click(all("[data-resource-end-closed]")[0]);
		await click(all("button").find(el => el.textContent === "End processes"));
		expect(sessions.act).toHaveBeenLastCalledWith({ kind: "endAll" }, "pc-b");
		// The computer drops off while the confirm is open: the action still names it, never this computer.
		await click(all("[data-resource-end-closed]")[0]);
		const paired = useRemoteStore.getState().state;
		await act(async () =>
			useRemoteStore.setState({
				state: { ...paired, hosts: paired?.hosts.map(host => ({ ...host, state: "offline" })) } as never,
			}),
		);
		await click(all("button").find(el => el.textContent === "End processes"));
		expect(sessions.act).toHaveBeenCalledTimes(3);
		expect(sessions.act).toHaveBeenLastCalledWith({ kind: "endAll" }, "pc-b");
		await act(async () => useRemoteStore.setState({ state: paired }));
		await click(all("[data-resources-machine='pc-b'] button")[0]);
		// This computer's row brings its own list back, with its actions.
		await click(all("[data-resources-machine='local'] button")[0]);
		expect(all("[data-resources-machine='local'] button")[0].getAttribute("aria-pressed")).toBe("true");
		expect(all("[data-resource-sleep]").length).toBeGreaterThan(0);
		expect(hostUse.mock.calls.at(-2)).toEqual(["pc-b", false]);
		// A paired host is asked every 5 seconds while the popover shows this computer's list.
		const asked = hostUse.mock.calls.length;
		await act(async () => vi.advanceTimersByTime(5_000));
		await flush();
		expect(hostUse.mock.calls.length).toBe(asked + 2);
		// The picked host's list is read every 2 seconds, the others' rows at their slower pace.
		await click(all("[data-resources-machine='pc-b'] button")[0]);
		hostUse.mockClear();
		await act(async () => vi.advanceTimersByTime(2_000));
		await flush();
		expect(hostUse.mock.calls).toEqual([["pc-b", true]]);
		await act(async () => vi.advanceTimersByTime(2_000));
		await flush();
		expect(hostUse.mock.calls.slice(1)).toEqual([
			["pc-b", true],
			["pc-d", false],
		]);
		setFocusedSessionRuntime(null);
		useTabsStore.setState({ tabs: [], activeTabId: null });
		useRemoteStore.getState().reset();
		hostUse.mockImplementation(async (_device, detail) => machineResources(hostResourceUsageFixture(), detail));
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
