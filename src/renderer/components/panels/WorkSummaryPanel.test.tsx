import { parseHTML } from "linkedom";
import { act } from "react";
import type { Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, onTestFinished, vi } from "vitest";
import type { RpcAsyncJobItem, RpcGitChanges, RpcGitCompare, RpcJobRow } from "../../../shared/rpc-types";
import { quietBots } from "../../dev-harness/fixture-quiet-bot";
import { I18nProvider } from "../../lib/i18n";
import { useBotsStore } from "../../stores/bots";
import { useSessionStore } from "../../stores/session";
import { useTabsStore } from "../../stores/tabs";
import { useTodoStore } from "../../stores/todo";
import { type ToolEntry, useToolsStore } from "../../stores/tools";
import { useUiStore } from "../../stores/ui";

const { document, window, Element, Event, HTMLElement, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis as Record<string, unknown>, {
	document,
	window,
	Element,
	Event,
	HTMLElement,
	Node,
	IS_REACT_ACT_ENVIRONMENT: true,
});
Object.assign(window, {
	requestAnimationFrame: (callback: () => void) => setTimeout(callback, 0),
	cancelAnimationFrame: (handle: ReturnType<typeof setTimeout>) => clearTimeout(handle),
});

let changes: RpcGitChanges = { isRepo: true, root: "/w", base: null, files: [], truncated: false };
let compare: RpcGitCompare | null = null;
let jobs: RpcJobRow[] = [];
const response = (command: string, data: unknown) => ({ type: "response", command, success: true, data });
const command = vi.fn(async (request: { type: string }) => {
	if (request.type === "get_git_compare") return response("get_git_compare", compare);
	if (request.type === "cancel_job") return response("cancel_job", {});
	return { type: "response", command: request.type, success: false, error: "unsupported" };
});
Reflect.set(window, "omp", {
	rpc: {
		command,
		getGitChanges: vi.fn(async () => response("get_git_changes", changes)),
		// A new fingerprint on every read: each test's mount reads the repository once.
		getGitFingerprint: vi.fn(async () => response("get_git_fingerprint", { fingerprint: String(Math.random()) })),
		getJobs: vi.fn(async () => response("get_jobs", { rows: jobs })),
	},
	prefs: { get: vi.fn(async () => undefined), set: vi.fn(async () => {}) },
});

const { createRoot } = await import("react-dom/client");
const { WorkSummaryPanel } = await import("./WorkSummaryPanel");

let root: Root;
let container: HTMLElement;

async function mount(cwd = "/w/agent"): Promise<void> {
	useTabsStore.setState({
		tabs: [{ id: "t1", cwd, status: "ready", kind: "agent", unreadDone: false }],
		activeTabId: "t1",
	});
	container = document.createElement("div") as unknown as HTMLElement;
	document.body.appendChild(container as never);
	root = createRoot(container as unknown as Element);
	await act(async () => {
		root.render(
			<I18nProvider>
				<WorkSummaryPanel />
			</I18nProvider>,
		);
	});
	// The repository and jobs reads land.
	await act(async () => {});
	await act(async () => {});
}

const section = (name: string) => container.querySelector(`[data-panel-section="${name}"]`);
const sections = () =>
	[...container.querySelectorAll("[data-panel-section]")].map(element => element.getAttribute("data-panel-section"));

/** Press the control `selector` finds inside `scope`; a missing one fails the test by name. */
async function press(scope: Element | null | undefined, selector: string): Promise<void> {
	const target = scope?.querySelector(selector) as unknown as HTMLButtonElement | null;
	if (!target) throw new Error(`Missing ${selector}`);
	await act(async () => target.click());
}

function tool(patch: Partial<ToolEntry>): ToolEntry {
	return {
		toolName: "bash",
		args: {},
		status: "done",
		streamingArgs: "",
		result: null,
		isError: false,
		startTime: 1,
		endTime: 2,
		...patch,
	};
}

beforeEach(() => {
	useSessionStore.setState({ cwd: "/w/agent" });
});

afterEach(async () => {
	await act(async () => root?.unmount());
	container?.remove();
	changes = { isRepo: true, root: "/w", base: null, files: [], truncated: false };
	compare = null;
	jobs = [];
	command.mockClear();
	useTodoStore.getState().reset();
	useToolsStore.getState().reset();
	useSessionStore.getState().reset();
	useTabsStore.getState().reset();
	useUiStore.setState({ panelTab: "work", panelVisible: false });
});

describe("the side panel's Work view", () => {
	it.each([true, false])("shows the bot name in the worktree with isRepo=%s", async isRepo => {
		const cwd = "/fixture/.momo/bots/모모-2";
		const state = useBotsStore.getState().state;
		onTestFinished(() => useBotsStore.setState({ state }));
		const bot = { ...quietBots("/sessions/home.jsonl", true)[0]!, name: "모모", folder: cwd };
		useBotsStore.setState({ state: { ...state, bots: [bot] } });
		useSessionStore.setState({ cwd });
		changes = { ...changes, isRepo };

		await mount(cwd);
		const label = section("worktree")?.querySelector("[data-path-text]");
		expect(label?.getAttribute("title")).toBe("모모");
		expect(label?.textContent).toBe("모모");
	});

	it("names the worktree: its branch, how far it is from its base, the uncommitted changes and the folder", async () => {
		changes = {
			isRepo: true,
			root: "/w/agent",
			base: null,
			files: [
				{ path: "src/a.ts", status: " M", added: 3, removed: 1 },
				{ path: "src/b.ts", status: "??", added: 5, removed: 0 },
			],
			truncated: false,
			head: {
				branch: "momo/agent/work-rail",
				upstream: null,
				ahead: 0,
				behind: 0,
				operation: null,
				stashes: 0,
				hasRemote: true,
			},
		};
		compare = {
			...changes,
			baseRef: "dev",
			source: "pinned",
			headOid: "abc",
			ahead: 3,
			behind: 0,
			conflicts: [],
		};
		await mount();
		expect(container.querySelector("[data-work-branch]")?.textContent).toBe("momo/agent/work-rail");
		expect(container.querySelector("[data-work-range]")?.textContent).toBe(
			"3 ahead of dev · 0 behind · 2 uncommitted",
		);
		expect(section("worktree")?.querySelector("[data-path-text]")?.getAttribute("title")).toBe("/w/agent");
	});

	it("lists the todos with the done ones struck, the one at work behind the working arc, and the share done", async () => {
		useTodoStore.getState().setPhases([
			{
				name: "Work",
				tasks: [
					{ content: "Remove the board column", status: "completed" },
					{ content: "Fold the composer rail", status: "in_progress" },
					{ content: "Bottom sheet", status: "pending" },
					{ content: "Dropped idea", status: "abandoned" },
				],
			},
		]);
		await mount();
		const todos = section("todos");
		expect(todos?.querySelector("h3 + span")?.textContent).toBe("1/3");
		const rows = [...(todos?.querySelectorAll("[data-todo-state]") ?? [])];
		expect(rows.map(row => [row.getAttribute("data-todo-state"), row.textContent])).toEqual([
			["done", "Remove the board column"],
			["active", "Fold the composer rail"],
			["open", "Bottom sheet"],
		]);
		expect(rows[0]?.querySelector(".line-through")).not.toBeNull();
		expect(rows[1]?.querySelector(".omp-working-arc")).not.toBeNull();
	});

	it("lists what the branch changed against its base with its lines, and a row opens Source Control", async () => {
		changes = { isRepo: true, root: "/w", base: null, files: [], truncated: false };
		compare = {
			isRepo: true,
			root: "/w",
			base: "dev",
			truncated: false,
			files: [
				{ path: "work-rail/WorkRail.tsx", status: "A", added: 86, removed: 0 },
				{ path: "layout/AppShell.tsx", status: "M", added: 12, removed: 41 },
				{ path: "work-board/WorkBoard.tsx", status: "D", added: 0, removed: 192 },
			],
			baseRef: "dev",
			source: "pinned",
			headOid: "abc",
			ahead: 1,
			behind: 0,
			conflicts: [],
		};
		await mount();
		const changed = section("changes");
		expect(changed?.querySelector("h3 + span")?.textContent).toBe("3");
		expect(changed?.textContent).toContain("+98");
		expect(changed?.textContent).toContain("−233");
		const files = [...(changed?.querySelectorAll("[data-work-file]") ?? [])];
		expect(files.map(row => row.querySelector("[data-change-status]")?.getAttribute("data-change-status"))).toEqual([
			"added",
			"modified",
			"deleted",
		]);
		await press(files[1], "button[data-row-hit]");
		expect(useUiStore.getState()).toMatchObject({ panelTab: "diff", panelVisible: true });
	});

	it("lists the newest check runs as receipts, passed, failed and running, and a row opens Checks", async () => {
		useToolsStore.setState({
			finishedTools: new Map([
				[
					"c1",
					tool({
						args: { command: "bun run check:types" },
						startTime: 10,
						endTime: 8_210,
						result: { content: [{ type: "text", text: "" }], details: { exitCode: 0 } },
					}),
				],
				[
					"c2",
					tool({
						args: { command: "bunx biome check src" },
						startTime: 20,
						endTime: 1_120,
						isError: true,
						status: "error",
						result: { content: [{ type: "text", text: "Found 2 errors." }], details: { exitCode: 1 } },
					}),
				],
			]),
			liveTools: new Map([["c3", tool({ args: { command: "bunx vitest run" }, status: "running", startTime: 30 })]]),
		} as never);
		await mount();
		const checks = section("checks");
		const rows = [...(checks?.querySelectorAll("[data-work-check]") ?? [])];
		expect(rows.map(row => row.getAttribute("data-work-check"))).toEqual(["running", "failed", "passed"]);
		expect(checks?.querySelector("h3 + span")?.textContent).toBe("1/3");
		// A receipt: how long it took and when it ended; the mark, never a second word, says how it went.
		expect(rows[2]?.querySelector("[data-list-row-end]")?.textContent).toMatch(/^8\.2s · /);
		expect(rows[2]?.querySelector("[data-list-row-end]")?.textContent).not.toContain("Passed");
		await press(rows[0], "button[data-row-hit]");
		expect(useUiStore.getState().panelTab).toBe("checks");
	});

	it("lists the dev servers running with Preview, Terminal and Stop, and leaves the section out while none runs", async () => {
		await mount();
		expect(section("ports")).toBeNull();
		await act(async () => root.unmount());
		const job: RpcAsyncJobItem = {
			id: "job-1",
			type: "bash",
			status: "running",
			label: "bun run dev",
			startTime: 1,
			resultPreview: "  VITE ready in 300 ms\n  ➜  Local:   http://localhost:5173/",
		};
		jobs = [{ kind: "job", depth: 0, cancellable: true, job } as RpcJobRow];
		await mount();
		const port = container.querySelector('[data-work-port="5173"]');
		expect(port?.textContent).toContain(":5173");
		await press(port, 'button[aria-label="Open in Preview"]');
		expect(useUiStore.getState()).toMatchObject({ panelTab: "preview", previewUrl: "http://localhost:5173/" });
		await press(port, 'button[aria-label="Stop"]');
		expect(command).toHaveBeenCalledWith(expect.objectContaining({ type: "cancel_job", jobId: "job-1" }));
	});

	it("draws its sections in order, one hairline apart, and only those with something to say", async () => {
		useTodoStore.getState().setPhases([{ name: "Work", tasks: [{ content: "One", status: "pending" }] }]);
		await mount();
		expect(sections()).toEqual(["worktree", "todos"]);
	});
});
