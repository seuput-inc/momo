import { parseHTML } from "linkedom";
import { act } from "react";
import type { Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { AgentReviewItem } from "../../../../shared/agent-control";
import { I18nProvider } from "../../../lib/i18n";
import { useAgentReviewStore } from "../../../stores/agent-review";
import { useClosedChildrenStore } from "../../../stores/closed-children";
import { useTabsStore } from "../../../stores/tabs";
import { useToastStore } from "../../../stores/toast";
import { useUiStore } from "../../../stores/ui";
import { useWorkBoardStore } from "../../../stores/work-board";

const { document, window, Event, HTMLElement, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis as Record<string, unknown>, {
	document,
	window,
	Event,
	HTMLElement,
	Node,
	IS_REACT_ACT_ENVIRONMENT: true,
});

const item = (patch: Partial<AgentReviewItem> = {}): AgentReviewItem => ({
	tabId: "child1",
	title: "Alpha",
	state: "needs-review",
	branch: "omp/agent/a",
	baseBranch: "main",
	commitsAhead: 2,
	files: 3,
	added: 20,
	removed: 4,
	uncommitted: 0,
	answer: "Done: tests pass",
	...patch,
});

let listed: AgentReviewItem[] = [];
const commandForTab = vi.fn(async (_tab: string, _command: { type: string }) => ({
	type: "response",
	success: true,
	data: { items: listed },
}));
const getJobs = vi.fn(async () => ({ type: "response", success: true, data: { rows: [] } }));
const getGoal = vi.fn(async () => ({ type: "response", success: true, data: { enabled: false } }));
const getUsage = vi.fn(async () => ({ type: "response", success: true, data: { reports: [] } }));
Reflect.set(window, "omp", {
	rpc: {
		getJobs,
		getGoal,
		getUsage,
		commandForTab,
		getGitUnlanded: vi.fn(async () => ({ type: "response", success: false, error: "no git" })),
	},
	prefs: { get: vi.fn(async () => undefined), set: vi.fn(async () => {}) },
});

const { createRoot } = await import("react-dom/client");
const { WorkBoard } = await import("./WorkBoard");
// The board's lazy chunks, loaded (and transformed) here once, so React.lazy finds them in the module cache and a
// mount never races a first transform: on a slow runner that took longer than any fixed wait.
await Promise.all([import("./WorkBoardOpened"), import("./WorkBoardSession"), import("./SessionSpendLine")]);

let container: HTMLElement;
let root: Root;
let pane: HTMLElement;

async function mount(more: Array<Record<string, unknown>> = [], sheet?: "bot" | "session"): Promise<void> {
	useTabsStore.setState({
		tabs: [
			{ id: "t1", cwd: "/w", status: "ready", kind: "agent", unreadDone: false, sessionPath: "/s/t1.jsonl" },
			...more,
		] as never,
		activeTabId: "t1",
		bundles: new Map(),
	});
	container = document.createElement("div") as unknown as HTMLElement;
	pane = document.createElement("section") as unknown as HTMLElement;
	pane.className = "omp-session-pane";
	container.appendChild(pane as never);
	document.body.appendChild(container as never);
	root = createRoot(pane as unknown as Element);
	await act(async () => {
		root.render(
			<I18nProvider>
				<WorkBoard pane={pane} sheet={sheet} />
			</I18nProvider>,
		);
	});
	// The lazy chunks are already loaded above: one macrotask lets React.lazy resolve from the module cache.
	await act(async () => {
		await new Promise(resolve => setTimeout(resolve, 0));
	});
}

const section = () => pane.querySelector('[data-board-section="review"]');
const buttons = () => [...pane.querySelectorAll(".omp-work-board-actions button")] as unknown as HTMLButtonElement[];

beforeEach(() => {
	listed = [];
	commandForTab.mockClear();
	useUiStore.setState({ panelVisible: false });
	useWorkBoardStore.getState().reset();
	useAgentReviewStore.getState().reset();
	useClosedChildrenStore.getState().reset();
	useToastStore.setState({ toasts: [] });
});

afterEach(async () => {
	await act(async () => root?.unmount());
	container?.remove();
});

describe("work board without a review section", () => {
	const unmerged = {
		id: "child1",
		cwd: "/w",
		status: "ready",
		kind: "agent",
		unreadDone: false,
		openedBy: "t1",
		title: "Alpha",
		lastRun: { stopReason: "stop", text: "ok" },
		worktree: { name: "a", branch: "omp/agent/a", baseCwd: "/w", path: "/wt/a" },
	};

	it("asks for the list when it mounts and shows a finished, unmerged child as a plain row with no buttons", async () => {
		listed = [item()];
		await mount([unmerged]);
		expect(commandForTab).toHaveBeenCalledWith("t1", { type: "agent_control_review" });
		expect(section()).toBeNull();
		expect(pane.textContent).not.toContain("Needs review");
		expect(pane.querySelector('[data-board-opened="child1"]')?.textContent).toContain("Alpha");
		expect(buttons()).toEqual([]);
		for (const label of ["Approve", "Discard", "Accept"]) expect(pane.textContent).not.toContain(label);
	});

	it("keeps a running, a failed and a conflicted child out of any review section", async () => {
		await mount();
		for (const patch of [
			{ state: "running" as const },
			{ branch: undefined, commitsAhead: 0, failed: true as const },
			{ state: "conflict" as const, note: "src/a.ts" },
		]) {
			await act(async () => useAgentReviewStore.getState().apply({ tabId: "t1", items: [item(patch)] }));
			expect(section()).toBeNull();
			expect(buttons()).toEqual([]);
		}
	});
});

describe("work board opened sessions", () => {
	it("reads once when a paired host first announces native review support", async () => {
		await mount();
		commandForTab.mockClear();
		const announce = (supported: boolean) =>
			act(async () => {
				useTabsStore.setState({
					tabs: [
						{
							id: "t1",
							cwd: "/w",
							status: "ready",
							kind: "agent",
							unreadDone: false,
							device: "peer",
							backend: { kind: "provider_cli", provider: "codex" },
							...(supported ? { agentControlReview: true as const } : {}),
						},
					],
				});
			});
		const reads = () => commandForTab.mock.calls.filter(([, sent]) => sent.type === "agent_control_review");
		await announce(false);
		expect(reads()).toHaveLength(0);
		await announce(true);
		expect(reads()).toHaveLength(1);
		await announce(true);
		expect(reads()).toHaveLength(1);
	});

	// The children that wait for an answer are rows of Needs you; the others, with the fold of the finished, of Now.
	const opened = () => pane.querySelector('[data-board-section="now"]');
	const needs = () => pane.querySelector('[data-board-section="needs"]');
	const child = (id: string, extra: Record<string, unknown> = {}) => ({
		id,
		cwd: "/w",
		status: "ready",
		kind: "agent",
		unreadDone: false,
		openedBy: "t1",
		...extra,
	});

	it("lists none of them in a bot's work sheet, whose Home names them as Workers; a session's sheet keeps them (#121)", async () => {
		const family = [
			child("c-run", { status: "running", task: "Run the suite" }),
			child("c-ask", { title: "Needs an answer", awaitingInput: "input" }),
		];
		await mount(family, "bot");
		expect(pane.querySelectorAll("[data-board-opened]")).toHaveLength(0);
		expect(pane.querySelectorAll("[data-board-section]")).toHaveLength(0);
		expect(pane.querySelector("[data-board-work-tree]")).toBeNull();
		await act(async () => root.unmount());
		container.remove();
		await mount(family, "session");
		expect(needs()?.querySelector('[data-board-opened="c-ask"]')).not.toBeNull();
		expect(opened()?.querySelector('[data-board-opened="c-run"]')).not.toBeNull();
	});

	it("lists the ones that wait under Needs you and the other unfinished under Now; the finished fold into one 'n done' row", async () => {
		listed = [
			item({ tabId: "c-run", state: "running", step: "running bash (vitest)", runningSince: Date.now() - 5_000 }),
			item({ tabId: "c-merge", branch: "omp/agent/m", baseBranch: "main", commitsAhead: 1 }),
		];
		await mount([
			child("c-done", { title: "Landed work", lastRun: { stopReason: "stop", text: "ok" } }),
			child("c-run", { status: "running", task: "Run the suite" }),
			child("c-ask", { title: "Needs an answer", awaitingInput: "input" }),
			child("c-merge", {
				title: "Unmerged work",
				lastRun: { stopReason: "stop", text: "ok" },
				worktree: { name: "m", branch: "omp/agent/m", baseCwd: "/w", path: "/wt/m" },
			}),
		]);
		// One main closed after its work landed: no tab, the same fold.
		await act(async () =>
			useClosedChildrenStore.setState({
				rows: [
					{
						path: "/s/closed.jsonl",
						openedBySession: "/s/t1.jsonl",
						title: "Closed work",
						cwd: "/w",
						closedAt: 1,
					},
				],
			}),
		);
		// A child at work is "Now"; one waiting for an answer is the person's, with a word saying it is a child session.
		expect(opened()?.textContent).toContain("Now");
		const waiting = [...(needs()?.querySelectorAll("[data-board-opened]") ?? [])];
		expect(waiting.map(row => [row.getAttribute("data-board-opened"), row.getAttribute("data-status")])).toEqual([
			["c-ask", "waiting"],
		]);
		expect(waiting[0]?.textContent).toMatch(/^Child/);
		const listedRows = () => [...(opened()?.querySelectorAll("[data-board-opened]") ?? [])];
		const rows = listedRows();
		expect(rows.map(row => [row.getAttribute("data-board-opened"), row.getAttribute("data-status")])).toEqual([
			["c-merge", "unmerged"],
			["c-run", "running"],
		]);
		expect(opened()?.querySelector("[data-board-more]")).toBeNull();
		// The finished tab and the closed session are one row, worded as the plan's fold, with no "closed" count.
		const fold = opened()?.querySelector("[data-board-opened-done]") as HTMLElement | null;
		expect(fold?.textContent).toBe("2 done");
		expect(fold?.getAttribute("data-open")).toBe("false");
		expect(opened()?.textContent).not.toContain("closed");
		// A tap lists them in place (the phone's strip stays open for it), each still opening its session.
		expect(fold?.hasAttribute("data-board-expands")).toBe(true);
		await act(async () => fold?.click());
		expect(fold?.getAttribute("data-open")).toBe("true");
		expect(listedRows().map(row => [row.getAttribute("data-board-opened"), row.getAttribute("data-status")])).toEqual(
			[
				["c-merge", "unmerged"],
				["c-run", "running"],
				["c-done", "done"],
				["/s/closed.jsonl", "done"],
			],
		);
		// Now never takes the attention tone (it tinted every row); Needs you does.
		expect(opened()?.hasAttribute("data-tone")).toBe(false);
		expect(needs()?.getAttribute("data-tone")).toBe("attention");
		// One line each: the title on the row; what it does now, its branch and merge state in the tooltip.
		expect(rows[1]?.textContent).toContain("Run the suite");
		expect(rows[1]?.getAttribute("title")).toContain("running bash (vitest)");
		expect(rows[0]?.getAttribute("title")).toContain("omp/agent/m → main");
		expect(rows[0]?.getAttribute("title")).toContain("Ready to merge");
		// Clean finish with commits nobody merged is never red: the info mark, not the danger one.
		expect(rows[0]?.querySelector(".omp-work-board-kind")?.getAttribute("data-tone")).toBe("info");
		expect(pane.querySelector('[data-board-opened] [data-tone="danger"]')).toBeNull();
	});

	it("shows only the fold when every child finished", async () => {
		await mount([child("c-done", { title: "Landed work", lastRun: { stopReason: "stop", text: "ok" } })]);
		expect(opened()?.querySelectorAll("[data-board-opened]")).toHaveLength(0);
		expect(opened()?.querySelector("[data-board-opened-done]")?.textContent).toBe("1 done");
		// Nothing runs: the section is the sessions' own, not "Now".
		expect(opened()?.textContent).toContain("Child sessions");
		expect(opened()?.querySelector(".omp-work-board-count")).toBeNull();
	});

	it("counts the children waiting for an answer in Needs you, as many as their rows, never as idle", async () => {
		await mount([
			child("c-ask1", { title: "First question", awaitingInput: "input" }),
			child("c-ask2", { title: "Second question", awaitingInput: "input" }),
			child("c-run", { status: "running", task: "Run the suite" }),
		]);
		const waitingRows = needs()?.querySelectorAll('[data-board-opened][data-status="waiting"]') ?? [];
		expect(waitingRows).toHaveLength(2);
		// The section says the figure, as many as its rows (the head draws no clause); a child at work is Now's row.
		expect(needs()?.querySelector(".omp-work-board-count")?.textContent).toBe("2");
		expect(pane.querySelector(".omp-work-board-pulse")?.getAttribute("data-state")).toBe("waiting");
	});

	it("pulses working, never idle, while a child it opened runs and nothing else does", async () => {
		await mount([child("c-run", { status: "running", task: "Run the suite" })]);
		expect(pane.querySelector(".omp-work-board-pulse")?.getAttribute("data-state")).toBe("working");
	});

	it("reads Stopping in place of a child's step while a stop of it is in flight", async () => {
		listed = [item({ tabId: "c-run", state: "running", step: "running bash (vitest)", stopping: true })];
		await mount([child("c-run", { status: "running", task: "Run the suite" })]);
		const activity = () =>
			opened()?.querySelector('[data-board-opened="c-run"] [data-board-child-activity]')?.textContent;
		expect(activity()).toBe("Stopping…");
		const title = opened()?.querySelector('[data-board-opened="c-run"]')?.getAttribute("title");
		expect(title).toContain("Stopping…");
		expect(title).not.toContain("running bash");
		// The stop ended: main's next list has no flag, and the step is back.
		const running = item({ tabId: "c-run", state: "running", step: "running bash (vitest)" });
		await act(async () => useAgentReviewStore.getState().apply({ tabId: "t1", items: [running] }));
		expect(activity()).toBe("running bash (vitest)");
	});

	it("shows four running opened sessions as one-line rows named by their task, none under Needs review", async () => {
		const tasks = ["Fix upload", "Port the parser", "Write docs", "Audit deps"];
		// Main pushes each running child with the stored title still empty.
		listed = tasks.map((_, index) => item({ tabId: `c${index}`, title: "", state: "running", step: "running bash" }));
		await mount(tasks.map((task, index) => child(`c${index}`, { status: "running", task })));
		expect(section()).toBeNull();
		expect(pane.textContent).not.toContain("Needs review");
		expect(pane.textContent).not.toContain("Untitled session");
		const rows = [...(opened()?.querySelectorAll("[data-board-opened]") ?? [])];
		expect(rows.map(row => row.getAttribute("data-status"))).toEqual(["running", "running", "running"]);
		expect(rows.map(row => row.textContent)).toEqual(tasks.slice(0, 3).map(task => expect.stringContaining(task)));
		for (const row of rows) expect(row.getAttribute("title")).toContain("running bash");
		// The fourth folds into "+1 more".
		expect(opened()?.querySelector("[data-board-more]")?.getAttribute("data-board-more")).toBe("1");
	});

	it("opens the Work tree from an icon button in the head of the section that lists the children, never from a row", async () => {
		await mount([child("c-run", { status: "running", task: "Run the suite" })]);
		const button = opened()?.querySelector("[data-board-work-tree]") as unknown as HTMLButtonElement | null;
		expect(button?.tagName).toBe("BUTTON");
		expect(button?.getAttribute("aria-label")).toBe("Open the work tree");
		expect(opened()?.querySelector("li [data-board-work-tree]")).toBeNull();
		await act(async () => button?.click());
		expect(useUiStore.getState().viewSheet?.view).toBe("work");
		expect(pane.querySelectorAll("[data-board-work-tree]")).toHaveLength(1);
	});

	it("puts the Work tree button in Needs you's head when every child waits and Now has nothing to list", async () => {
		await mount([child("c-ask", { title: "Needs an answer", awaitingInput: "input" })]);
		expect(opened()).toBeNull();
		expect(needs()?.querySelector(".omp-work-board-title [data-board-work-tree]")).not.toBeNull();
	});

	it("taps a row to show that session, and is absent without children", async () => {
		const applyAgentView = vi.fn(async () => {});
		useTabsStore.setState({ applyAgentView } as never);
		await mount();
		expect(opened()).toBeNull();
		await act(async () => root.unmount());
		container.remove();
		await mount([child("c1", { title: "One", status: "running" })]);
		await act(async () =>
			(opened()?.querySelector("[data-board-opened]") as unknown as HTMLButtonElement | null)?.click(),
		);
		expect(applyAgentView).toHaveBeenCalledWith({ tabId: "c1", how: "focus" });
	});

	it("offers a paired host's child as a button only once its session file is known, then opens that file there", async () => {
		const openTab = vi.fn(async () => "view-1");
		useTabsStore.setState({ openTab } as never);
		await mount();
		const remote = (patch: Partial<AgentReviewItem>) =>
			item({ tabId: "h1", title: "Remote child", state: "running", foreign: true, device: "host-1", ...patch });
		const row = () => opened()?.querySelector('[data-board-opened="h1"]') as unknown as HTMLElement | null;
		// Still starting on its host: no file yet, and the host's tab id is no tab here, so nothing could open it.
		await act(async () => useAgentReviewStore.getState().apply({ tabId: "t1", items: [remote({})] }));
		expect(row()?.textContent).toContain("Remote child");
		// A tap only opens the row in place, to read its tooltip.
		expect(row()?.getAttribute("aria-expanded")).toBe("false");
		await act(async () => row()?.click());
		expect(openTab).not.toHaveBeenCalled();
		await act(async () =>
			useAgentReviewStore.getState().apply({ tabId: "t1", items: [remote({ sessionPath: "/host/s/h1.jsonl" })] }),
		);
		expect(row()?.tagName).toBe("BUTTON");
		await act(async () => row()?.click());
		expect(openTab).toHaveBeenCalledWith(
			expect.objectContaining({ sessionPath: "/host/s/h1.jsonl", device: "host-1", kind: "agent" }),
		);
	});
});
