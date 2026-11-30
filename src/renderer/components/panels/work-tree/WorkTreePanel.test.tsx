/**
 * Side panel › Work tree: one family per session with children (live rows listed, finished ones in a closed fold,
 * model, role and cost on every child row), following each session's summary as it changes; the unused worktrees
 * of the repository with removal only for the ones whose work landed, after a confirm. linkedom + react-dom harness
 * (chat/reasoning/ReasoningRow.test.tsx); `window.omp.rpc.command` answers the two worktree commands.
 */

import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createStore } from "zustand/vanilla";
import type { SavedWorktree } from "../../../../shared/disk-care";
import type { RpcCommand, RpcOrphanWorktrees, RpcResponse, SubagentSnapshot } from "../../../../shared/rpc-types";
import type { SummaryAgent } from "../../../../shared/session-summary";
import { I18nProvider, translate } from "../../../lib/i18n";
import { resetLastReadForTest } from "../../../lib/last-read";
import { useAgentReviewStore } from "../../../stores/agent-review";
import { useClosedChildrenStore } from "../../../stores/closed-children";
import { LOCAL_SUMMARIES, useHostedSessionsStore } from "../../../stores/hosted-sessions";
import { useSessionStore } from "../../../stores/session";
import {
	deleteSessionRuntime,
	registerSessionRuntime,
	setFocusedSessionRuntime,
} from "../../../stores/session-runtime-context";
import { type SessionTab, useTabsStore } from "../../../stores/tabs";
import { WorkTreePanel } from "./WorkTreePanel";

const { document, window, Event, HTMLElement, Element, Node, MouseEvent } = parseHTML("<html><body></body></html>");
const globals = globalThis as Record<string, unknown>;
Object.assign(globals, { document, window, Event, HTMLElement, Element, Node, MouseEvent });
globals.IS_REACT_ACT_ENVIRONMENT = true;
globals.requestAnimationFrame = (callback: () => void) => setTimeout(callback, 0);

interface TestElement {
	textContent: string | null;
	remove: () => void;
	click: () => void;
	getAttribute: (name: string) => string | null;
	querySelector: (selector: string) => TestElement | null;
	querySelectorAll: (selector: string) => TestElement[];
}

let container: TestElement;
let root: Root;
const sent: RpcCommand[] = [];
let orphans: RpcOrphanWorktrees;
let saved: SavedWorktree[];

const agent = (id: string, index: number, status: string, cost: number): SubagentSnapshot =>
	({
		id,
		index,
		agent: "task",
		status,
		lastUpdate: 0,
		description: `Agent ${id}`,
		progress: { cost, modelRole: "task", resolvedModel: "anthropic/claude-x" },
	}) as SubagentSnapshot;

// This window's record of the session's subagents: only the finished one is read from it (the closed fold).
const roster = createStore(() => ({ subagents: new Map([["b", agent("b", 2, "completed", 0.2)]]) }));

/** What main says of the boss's session: its subagents at work, as its sidebar row lists them. */
function summarizeBoss(agents: SummaryAgent[]): void {
	useHostedSessionsStore.setState({
		summaries: {
			[LOCAL_SUMMARIES]: {
				version: "test.1",
				sessions: [
					{ sessionPath: "/s/boss.jsonl", tabId: "boss", cwd: "/repo", kind: "agent", status: "ready", agents },
				],
			},
		},
	});
}

const atWork: SummaryAgent = {
	id: "a",
	index: 1,
	agent: "task",
	status: "running",
	title: "Agent a",
	startedAt: 0,
	model: "anthropic/claude-x",
	role: "task",
	cost: 0.1,
};

const tabs = [
	{ id: "boss", cwd: "/repo", status: "ready", kind: "agent", title: "Boss", sessionPath: "/s/boss.jsonl" },
	{
		id: "kid",
		cwd: "/wt/a",
		status: "running",
		kind: "agent",
		title: "Fix parser",
		openedBy: "boss",
		sessionPath: "/s/kid.jsonl",
	},
	{
		id: "far",
		cwd: "C:\\repo",
		status: "running",
		kind: "agent",
		title: "On the PC",
		openedBy: "boss",
		device: "pc1",
		sessionPath: "C:\\s\\far.jsonl",
	},
] as SessionTab[];

async function settle() {
	await act(async () => {
		const { promise, resolve } = Promise.withResolvers<void>();
		setTimeout(resolve, 0);
		await promise;
	});
}

async function mount() {
	container = document.createElement("div") as unknown as TestElement;
	document.body.appendChild(container as never);
	root = createRoot(container as unknown as Element);
	await act(async () => {
		root.render(
			<I18nProvider>
				<WorkTreePanel />
			</I18nProvider>,
		);
	});
	await settle();
}

beforeEach(() => {
	sent.length = 0;
	saved = [
		{
			id: "s1",
			path: "/wt/gui-s1",
			repo: "/repo",
			branch: "omp/agent/s1",
			head: "abc",
			savedBranch: null,
			removedAt: 1,
			archivedFiles: 3,
			archivedBytes: 2048,
		},
		{
			id: "s2",
			path: "/wt/gui-s2",
			repo: "/repo",
			branch: null,
			head: "def",
			savedBranch: "omp/saved/s2",
			removedAt: 1,
			archivedFiles: 0,
			archivedBytes: 0,
		},
	];
	orphans = {
		root: "/wt",
		worktrees: [
			{
				path: "/wt/gui-a",
				branch: "omp/agent/a",
				repo: "/repo",
				state: "landed",
				squashed: true,
				commitsAhead: 0,
				dirtyFiles: 0,
				modifiedAt: 1,
			},
			{
				path: "/wt/gui-b",
				branch: "omp/agent/b",
				repo: "/repo",
				state: "unlanded",
				commitsAhead: 2,
				dirtyFiles: 0,
				modifiedAt: 1,
			},
			{
				path: "/wt/gui-c",
				branch: "omp/agent/c",
				repo: "/repo",
				state: "dirty",
				commitsAhead: 0,
				dirtyFiles: 3,
				modifiedAt: 1,
			},
		],
	};
	const command = vi.fn(async (cmd: RpcCommand): Promise<RpcResponse> => {
		sent.push(cmd);
		if (cmd.type === "get_session_spend")
			return {
				type: "response",
				command: cmd.type,
				success: true,
				data: { providers: {}, billing: { anthropic: "subscription", openai: "metered" } },
			};
		if (cmd.type === "remove_orphan_worktree") {
			orphans = { ...orphans, worktrees: orphans.worktrees.filter(row => row.path !== cmd.path) };
			return { type: "response", command: cmd.type, success: true, data: { removal: "branch-kept" } };
		}
		if (cmd.type === "get_saved_worktrees")
			return { type: "response", command: cmd.type, success: true, data: { worktrees: saved } };
		if (cmd.type === "restore_saved_worktree") {
			const id = cmd.savedId;
			const path = saved.find(row => row.id === id)?.path ?? "";
			saved = saved.filter(row => row.id !== id);
			return {
				type: "response",
				command: cmd.type,
				success: true,
				data: { path, branch: null, archive: { restored: 3, skipped: 0 } },
			};
		}
		return { type: "response", command: cmd.type, success: true, data: orphans };
	});
	Object.assign(window, {
		omp: { rpc: { command, getSessionSpend: () => command({ type: "get_session_spend" }) } },
	});
	registerSessionRuntime({
		tabId: "boss",
		command: command as never,
		stores: new Map([["subagents", roster as never]]),
	});
	setFocusedSessionRuntime("boss");
	useTabsStore.setState({ tabs, activeTabId: "boss" });
	summarizeBoss([atWork]);
	// A ready omp: the session's spend (and with it the providers' billing) is read.
	useSessionStore.setState({ status: "ready" });
	useAgentReviewStore.setState({
		byTab: {},
		usage: {
			// The session's own journal as its host split it: replies on the subscription, the judge's calls metered.
			"/s/boss.jsonl": { cost: 1, split: { charged: 0.01, estimate: 0.99 } },
			"/s/kid.jsonl": { model: "openai/gpt-z", cost: 0.05 },
			"C:\\s\\far.jsonl": { model: "openai/gpt-z", cost: 0.03 },
		},
	});
	useClosedChildrenStore.setState({
		rows: [
			{
				path: "/s/old.jsonl",
				openedBySession: "/s/boss.jsonl",
				title: "Old",
				cwd: "/repo",
				closedAt: 1,
				model: "anthropic/claude-x",
				cost: 0.07,
			},
		],
	});
});

afterEach(async () => {
	await act(async () => root.unmount());
	container?.remove();
	deleteSessionRuntime("boss");
	useTabsStore.setState({ tabs: [], activeTabId: null });
	useHostedSessionsStore.setState({ summaries: {} });
	useSessionStore.setState({ status: "starting" });
	useAgentReviewStore.getState().reset();
	useClosedChildrenStore.getState().reset();
	resetLastReadForTest();
});

const rowKeys = (selector = "[data-work-tree-row]") =>
	container.querySelectorAll(selector).map(row => row.getAttribute("data-work-tree-row"));

describe("WorkTreePanel", () => {
	it("lists the family with model, role and cost on every child, an estimate marked as one, finished ones folded", async () => {
		await mount();
		expect(rowKeys()).toEqual(["tab:boss", "agent:boss:a", "tab:kid", "tab:far"]);
		const title = (key: string) =>
			container.querySelector(`[data-work-tree-row="${key}"]`)?.getAttribute("aria-label") ?? "";
		const cost = (key: string) =>
			container.querySelector(`[data-work-tree-row="${key}"] [data-work-tree-cost]`)?.textContent;
		// A subscription's spend is an estimate at API prices, never shown as a charge; a metered provider's is one.
		expect(title("agent:boss:a")).toContain("anthropic/claude-x · @task");
		expect(title("agent:boss:a")).toContain(translate("cost.estimate", { cost: "$0.10" }));
		expect(cost("agent:boss:a")).toBe("≈ $0.10");
		expect(title("tab:kid")).toContain(translate("cost.charged", { cost: "$0.05" }));
		expect(cost("tab:kid")).toBe("$0.05");
		expect(title("tab:far")).toContain("pc1");
		// The whole family, each kind apart and never one sum. Charged: the session's judge 0.01 + kid 0.05 + far 0.03.
		// Estimate: the session's 0.99 + 0.1 at work + 0.07 (closed). The finished subagent's 0.2 is in the journal.
		const summary = (kind: string) =>
			container.querySelector(`[data-work-tree-summary] [data-cost-kind="${kind}"]`)?.textContent;
		expect(summary("charged")).toBe("$0.09");
		expect(summary("estimate")).toBe(" · ≈ $1.16");
		expect(container.querySelector("[data-work-tree-summary]")?.getAttribute("title")).toBe(
			`${translate("cost.charged", { cost: "$0.09" })} · ${translate("cost.estimate", { cost: "$1.16" })}`,
		);

		const fold = container.querySelector("[data-work-tree-finished]");
		expect(fold?.getAttribute("aria-expanded")).toBe("false");
		expect(fold?.textContent).toBe("Finished 2");
		await act(async () => fold?.click());
		expect(rowKeys("[data-work-tree-finished-rows] [data-work-tree-row]")).toEqual([
			"agent:boss:b",
			"session:/s/old.jsonl",
		]);
	});

	it("follows the session's summary as its subagent finishes", async () => {
		await mount();
		await act(async () => summarizeBoss([]));
		expect(rowKeys()).toEqual(["tab:boss", "tab:kid", "tab:far"]);
		// Both finished: their spend is in the session's journal (main's next push), no longer counted on their own.
		expect(container.querySelector("[data-work-tree-summary]")?.textContent).toBe("$0.09 · ≈ $1.06");
	});

	it("lists unused worktrees and removes only a landed one, after a confirm, then reads again", async () => {
		await mount();
		const rows = container.querySelectorAll("[data-orphan-worktree]");
		expect(rows.map(row => [row.getAttribute("data-state"), row.getAttribute("data-squashed")])).toEqual([
			["landed", "true"],
			["unlanded", null],
			["dirty", null],
		]);
		expect(rows[0]?.textContent).toContain("Squash-merged");
		expect(rows[1]?.textContent).toContain("2 unlanded");
		expect(container.querySelectorAll("[data-orphan-remove]").map(b => b.getAttribute("data-orphan-remove"))).toEqual(
			["/wt/gui-a"],
		);
		await act(async () => container.querySelector('[data-orphan-remove="/wt/gui-a"]')?.click());
		expect(sent.some(cmd => cmd.type === "remove_orphan_worktree")).toBe(false);
		const confirm = Array.from(document.querySelectorAll("button")).find(button => button.textContent === "Remove");
		await act(async () => (confirm as unknown as TestElement).click());
		await settle();
		expect(sent.filter(cmd => cmd.type === "remove_orphan_worktree")).toEqual([
			{ type: "remove_orphan_worktree", path: "/wt/gui-a" },
		]);
		expect(container.querySelectorAll("[data-orphan-worktree]")).toHaveLength(2);
	});

	it("lists saved worktrees, restores one by its id and reads again, and hides when none are saved", async () => {
		await mount();
		const rows = container.querySelectorAll("[data-saved-worktree]");
		expect(rows.map(row => row.getAttribute("data-saved-worktree"))).toEqual(["s1", "s2"]);
		expect(rows[0]?.textContent).toContain("gui-s1");
		expect(rows[0]?.textContent).toContain("omp/agent/s1");
		expect(rows[1]?.textContent).toContain("omp/saved/s2");
		await act(async () => container.querySelector('[data-saved-restore="s1"]')?.click());
		await settle();
		expect(sent.filter(cmd => cmd.type === "restore_saved_worktree")).toEqual([
			{ type: "restore_saved_worktree", savedId: "s1" },
		]);
		expect(container.querySelectorAll("[data-saved-worktree]")).toHaveLength(1);
		saved = [];
		await act(async () => container.querySelector('[data-saved-restore="s2"]')?.click());
		await settle();
		expect(container.querySelector("[data-saved-worktrees]")).toBeNull();
	});
});
