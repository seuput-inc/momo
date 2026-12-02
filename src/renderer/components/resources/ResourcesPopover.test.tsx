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
import { MemoryPane } from "./MemoryPane";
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
		const row = all("[data-resource-pty]")[0];
		expect(row.textContent).toContain("4732");
		await click(row.querySelector("button"));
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
