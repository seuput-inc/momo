/**
 * WorktreeCloseDialog contract: deleting removes the checkout the tab was
 * bound to at spawn (`tab.worktree.path`), never the tab's current cwd, which
 * follows session switches and may name a different directory by then.
 */
import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { RpcCommand, RpcResponse } from "../../../shared/rpc-types";
import { unsavedSessionKey } from "../../../shared/session-summary";
import { I18nProvider, translate } from "../../lib/i18n";
import { LOCAL_SUMMARIES, useHostedSessionsStore } from "../../stores/hosted-sessions";
import { useTabsStore } from "../../stores/tabs";
import { useToastStore } from "../../stores/toast";
import { useUiStore } from "../../stores/ui";
import { WorktreeCloseDialog } from "./WorktreeCloseDialog";

const { document, window, Event, CustomEvent, HTMLElement, Node } = parseHTML("<html><body></body></html>");
const globals = globalThis as Record<string, unknown>;
globals.document = document;
globals.window = window;
globals.Event = Event;
globals.CustomEvent = CustomEvent;
globals.HTMLElement = HTMLElement;
globals.Node = Node;
globals.IS_REACT_ACT_ENVIRONMENT = true;
globals.requestAnimationFrame = (callback: () => void) => setTimeout(callback, 0);

const elementPrototype = HTMLElement.prototype as unknown as Record<string, unknown>;
if (typeof elementPrototype.focus !== "function") elementPrototype.focus = () => {};

const WORKTREE_PATH = "/home/u/.omp/wt/gui-fix-1234567";
const MAIN_CHECKOUT = "/home/u/projects/app";

let container: HTMLElement | undefined;
let root: Root | undefined;

async function flush(): Promise<void> {
	await act(async () => {
		const { promise, resolve } = Promise.withResolvers<void>();
		setTimeout(resolve, 0);
		await promise;
	});
}

afterEach(async () => {
	if (root) await act(async () => root?.unmount());
	container?.remove();
	useUiStore.setState({ worktreeClosePrompt: null });
	useTabsStore.getState().reset();
	useHostedSessionsStore.setState({ summaries: {} });
	useToastStore.setState({ toasts: [] });
});

const IDENTITY = {
	path: WORKTREE_PATH,
	primary: MAIN_CHECKOUT,
	admin: `${MAIN_CHECKOUT}/.git/worktrees/fix`,
	head: "a".repeat(40),
	branch: "omp/gui/fix",
	tip: "a".repeat(40),
};

function workOf(...files: string[]) {
	return {
		dirty: files.map(file => ({ path: file, size: 6, modifiedMs: 1 })),
		ignored: [],
		ignoredComplete: true,
		commits: [],
		submodules: false,
		locked: false,
	};
}

function stubTabs(
	commandForTab: (tabId: string, command: RpcCommand) => Promise<RpcResponse>,
	path = WORKTREE_PATH,
	branch = "omp/gui/fix",
): void {
	Object.assign(window, {
		omp: {
			rpc: { commandForTab },
			tabs: {
				list: vi.fn(async () => []),
				close: vi.fn(async () => true),
				setActive: vi.fn(async () => true),
				setView: vi.fn(async () => true),
			},
		},
	});
	useTabsStore.setState({
		tabs: [
			{
				kind: "agent",
				id: "a",
				// The session switched away: the tab's cwd is no longer its worktree.
				cwd: MAIN_CHECKOUT,
				status: "ready",
				unreadDone: false,
				backend: { kind: "provider_cli", provider: "codex" },
				worktree: { name: "fix", branch, baseCwd: MAIN_CHECKOUT, path },
			},
			{ kind: "agent", id: "b", cwd: MAIN_CHECKOUT, status: "ready", unreadDone: false },
		],
		activeTabId: "a",
	});
	useUiStore.setState({ worktreeClosePrompt: { tabId: "a" } });
}

async function mountDialog(): Promise<void> {
	container = document.createElement("div");
	document.body.appendChild(container);
	const mounted = createRoot(container);
	root = mounted;
	await act(async () => {
		mounted.render(
			<I18nProvider>
				<WorktreeCloseDialog />
			</I18nProvider>,
		);
	});
	await flush();
}

async function clickButton(label: string): Promise<void> {
	const button = Array.from(document.querySelectorAll("button")).find(candidate =>
		candidate.textContent?.includes(label),
	);
	expect(button, label).toBeDefined();
	const click = new Event("click", { bubbles: true, cancelable: true });
	// linkedom's Event has a getter-only eventPhase React writes to.
	Object.defineProperty(click, "eventPhase", { value: 0, writable: true, configurable: true });
	await act(async () => {
		button?.dispatchEvent(click);
	});
	await flush();
}

const ok = (command: RpcCommand, data: unknown): RpcResponse => ({
	type: "response",
	command: command.type,
	success: true,
	data,
});

describe("WorktreeCloseDialog", () => {
	it("keeps a guarded close's rule: Keep & close asks main to refuse a busy tab, and a run that starts holds both choices", async () => {
		const commandForTab = vi.fn(async (_tabId: string, command: RpcCommand): Promise<RpcResponse> => {
			if (command.type === "worktree_removal_preview") return ok(command, { identity: IDENTITY, work: workOf() });
			if (command.type === "get_git_status")
				return ok(command, { isRepo: true, branch: "omp/gui/fix", staged: 0, unstaged: 0, untracked: 0 });
			if (command.type === "worktree_remove") return ok(command, { removed: true });
			return { type: "response", command: command.type, success: false, error: "not under test" };
		});
		stubTabs(commandForTab);
		useUiStore.setState({ worktreeClosePrompt: { tabId: "a", rejectIfBusy: true } });
		await mountDialog();
		const close = (window as unknown as { omp: { tabs: { close: ReturnType<typeof vi.fn> } } }).omp.tabs.close;

		// The child starts a turn while the dialog is open: neither choice closes it nor removes its checkout.
		act(() =>
			useTabsStore.setState(state => ({
				tabs: state.tabs.map(entry => (entry.id === "a" ? { ...entry, status: "running" } : entry)),
			})),
		);
		await flush();
		expect(document.querySelector("[data-worktree-close-running]")).not.toBeNull();
		await clickButton(translate("worktreeClose.keep"));
		// Delete is not offered at all while its omp runs (no status read), so nothing removes the checkout.
		const remove = Array.from(document.querySelectorAll("button")).find(button =>
			button.textContent?.includes(translate("worktreeClose.delete")),
		);
		if (remove) await clickButton(translate("worktreeClose.delete"));
		expect(close).not.toHaveBeenCalled();
		expect(commandForTab.mock.calls.some(([, command]) => command.type === "worktree_remove")).toBe(false);
		expect(useUiStore.getState().worktreeClosePrompt).toEqual({ tabId: "a", rejectIfBusy: true });

		// Idle again: Keep & close goes, still guarded.
		act(() =>
			useTabsStore.setState(state => ({
				tabs: state.tabs.map(entry => (entry.id === "a" ? { ...entry, status: "ready" } : entry)),
			})),
		);
		await flush();
		await clickButton(translate("worktreeClose.keep"));
		await vi.waitFor(() => expect(close).toHaveBeenCalledWith("a", undefined, { rejectIfBusy: true }));
	});

	it("holds both choices of a guarded close once the host's summary says the session runs, before the tab's own signal", async () => {
		const commandForTab = vi.fn(async (_tabId: string, command: RpcCommand): Promise<RpcResponse> => {
			if (command.type === "worktree_removal_preview") return ok(command, { identity: IDENTITY, work: workOf() });
			if (command.type === "get_git_status")
				return ok(command, { isRepo: true, branch: "omp/gui/fix", staged: 0, unstaged: 0, untracked: 0 });
			if (command.type === "worktree_remove") return ok(command, { removed: true });
			return { type: "response", command: command.type, success: false, error: "not under test" };
		});
		stubTabs(commandForTab);
		// A paired host's tab: its summary comes from that host, keyed by its device.
		useTabsStore.setState(state => ({
			tabs: state.tabs.map(entry =>
				entry.id === "a" ? { ...entry, device: "host-1", sessionPath: "/s/fix.jsonl" } : entry,
			),
		}));
		useUiStore.setState({ worktreeClosePrompt: { tabId: "a", rejectIfBusy: true } });
		await mountDialog();
		const close = (window as unknown as { omp: { tabs: { close: ReturnType<typeof vi.fn> } } }).omp.tabs.close;
		expect(document.querySelector("[data-worktree-close-running]")).toBeNull();

		// The host's summary flips to running; the tab here still says ready.
		act(() =>
			useHostedSessionsStore.setState({
				summaries: {
					[LOCAL_SUMMARIES]: { version: "t.1", sessions: [] },
					"host-1": {
						version: "t.1",
						sessions: [
							{
								sessionPath: "/s/fix.jsonl",
								tabId: "rt",
								cwd: WORKTREE_PATH,
								kind: "agent",
								status: "running",
								agents: [],
							},
						],
					},
				},
			}),
		);
		await flush();
		expect(useTabsStore.getState().tabs.find(entry => entry.id === "a")?.status).toBe("ready");
		expect(document.querySelector("[data-worktree-close-running]")).not.toBeNull();
		const button = (label: string) =>
			Array.from(document.querySelectorAll("button")).find(entry => entry.textContent?.includes(label));
		expect(button(translate("worktreeClose.keep"))?.disabled).toBe(true);
		expect(button(translate("worktreeClose.delete"))?.disabled).toBe(true);
		await clickButton(translate("worktreeClose.keep"));
		await clickButton(translate("worktreeClose.delete"));
		expect(close).not.toHaveBeenCalled();
		expect(commandForTab.mock.calls.some(([, command]) => command.type === "worktree_remove")).toBe(false);
		expect(useUiStore.getState().worktreeClosePrompt).toEqual({ tabId: "a", rejectIfBusy: true });
	});

	it("holds both choices for an unsaved remote child once its host's summary says it runs", async () => {
		const commandForTab = vi.fn(async (_tabId: string, command: RpcCommand): Promise<RpcResponse> => {
			if (command.type === "worktree_removal_preview") return ok(command, { identity: IDENTITY, work: workOf() });
			if (command.type === "get_git_status")
				return ok(command, { isRepo: true, branch: "omp/gui/fix", staged: 0, unstaged: 0, untracked: 0 });
			if (command.type === "worktree_remove") return ok(command, { removed: true });
			return { type: "response", command: command.type, success: false, error: "not under test" };
		});
		stubTabs(commandForTab);
		// A paired host's child tab whose omp has named no session file yet.
		useTabsStore.setState(state => ({
			tabs: state.tabs.map(entry => (entry.id === "a" ? { ...entry, device: "host-1" } : entry)),
		}));
		useUiStore.setState({ worktreeClosePrompt: { tabId: "a", rejectIfBusy: true } });
		await mountDialog();
		const close = (window as unknown as { omp: { tabs: { close: ReturnType<typeof vi.fn> } } }).omp.tabs.close;
		expect(document.querySelector("[data-worktree-close-running]")).toBeNull();

		// The host summarizes it under its own tab id (`rtab`, this tab's id) and says it runs; the tab here is ready.
		act(() =>
			useHostedSessionsStore.setState({
				summaries: {
					"host-1": {
						version: "t.1",
						sessions: [
							{
								sessionPath: unsavedSessionKey("a"),
								tabId: "a",
								cwd: WORKTREE_PATH,
								kind: "agent",
								status: "running",
								agents: [],
							},
						],
					},
				},
			}),
		);
		await flush();
		expect(useTabsStore.getState().tabs.find(entry => entry.id === "a")?.status).toBe("ready");
		expect(document.querySelector("[data-worktree-close-running]")).not.toBeNull();
		const button = (label: string) =>
			Array.from(document.querySelectorAll("button")).find(entry => entry.textContent?.includes(label));
		expect(button(translate("worktreeClose.keep"))?.disabled).toBe(true);
		expect(button(translate("worktreeClose.delete"))?.disabled).toBe(true);
		await clickButton(translate("worktreeClose.keep"));
		await clickButton(translate("worktreeClose.delete"));
		expect(close).not.toHaveBeenCalled();
		expect(commandForTab.mock.calls.some(([, command]) => command.type === "worktree_remove")).toBe(false);
	});

	it("Delete & close of a guarded close removes the checkout, then closes the tab with rejectIfBusy", async () => {
		const commandForTab = vi.fn(async (_tabId: string, command: RpcCommand): Promise<RpcResponse> => {
			if (command.type === "worktree_removal_preview") return ok(command, { identity: IDENTITY, work: workOf() });
			if (command.type === "get_git_status")
				return ok(command, { isRepo: true, branch: "omp/gui/fix", staged: 0, unstaged: 0, untracked: 0 });
			if (command.type === "worktree_remove") return ok(command, { removed: true });
			return { type: "response", command: command.type, success: false, error: "not under test" };
		});
		stubTabs(commandForTab);
		useUiStore.setState({ worktreeClosePrompt: { tabId: "a", rejectIfBusy: true } });
		await mountDialog();
		await clickButton(translate("worktreeClose.delete"));
		const close = (window as unknown as { omp: { tabs: { close: ReturnType<typeof vi.fn> } } }).omp.tabs.close;
		await vi.waitFor(() => expect(close).toHaveBeenCalledWith("a", undefined, { rejectIfBusy: true }));
	});

	it.each([
		{
			path: "/home/u/momo/workspaces/app/fix",
			branch: "momo/fix",
			dirty: false,
			button: "worktreeClose.delete" as const,
		},
		{ path: WORKTREE_PATH, branch: "omp/gui/fix", dirty: true, button: "worktreeClose.forceDelete" as const },
	])(
		"reads status and removes the Codex tab's bound worktree $path (dirty: $dirty)",
		async ({ path, branch, dirty, button }) => {
			const identity = { ...IDENTITY, path, branch };
			const work = dirty ? workOf("a.txt", "b.txt") : workOf();
			const commandForTab = vi.fn(async (_tabId: string, command: RpcCommand): Promise<RpcResponse> => {
				if (command.type === "worktree_remove") return ok(command, { removed: true });
				if (command.type === "worktree_removal_preview") return ok(command, { identity, work });
				if (command.type !== "get_git_status") {
					// Closing the tab hydrates the next one; that is not this dialog's concern.
					return { type: "response", command: command.type, success: false, error: "not under test" };
				}
				const unstaged = dirty ? 2 : 0;
				return ok(command, { isRepo: true, branch, staged: 0, unstaged, untracked: 0 });
			});
			stubTabs(commandForTab, path, branch);
			await mountDialog();
			expect(commandForTab).toHaveBeenCalledWith("a", { type: "get_git_status" });
			await clickButton(translate(button));

			const removals = commandForTab.mock.calls.filter(([, command]) => command.type === "worktree_remove");
			expect(removals.map(([, command]) => command)).toEqual([
				{
					type: "worktree_remove",
					path,
					branch,
					force: dirty,
					...(dirty ? { approvedIdentity: identity, approvedWork: work } : {}),
				},
			]);
		},
	);

	it("delta review blocker 2: Force delete approves the work pinned when the dialog opened, and a file saved after it makes the dialog read again", async () => {
		const opened = workOf("first");
		const now = workOf("first", "later");
		let previews = 0;
		const commandForTab = vi.fn(async (_tabId: string, command: RpcCommand): Promise<RpcResponse> => {
			if (command.type === "worktree_removal_preview") {
				previews += 1;
				return ok(command, { identity: IDENTITY, work: previews === 1 ? opened : now });
			}
			if (command.type === "worktree_remove") {
				const approved = (command as { approvedWork?: unknown }).approvedWork;
				if (JSON.stringify(approved) !== JSON.stringify(now))
					return {
						type: "response",
						command: command.type,
						success: false,
						code: "approval_changed",
						error: "The worktree was kept: its work changed since the close dialog listed it.",
					} as RpcResponse;
				return ok(command, { removed: true });
			}
			if (command.type === "get_git_status")
				return ok(command, { isRepo: true, branch: "omp/gui/fix", staged: 0, unstaged: 0, untracked: previews });
			return { type: "response", command: command.type, success: false, error: "not under test" };
		});
		stubTabs(commandForTab);
		await mountDialog();
		expect(document.body.textContent).toContain("first");
		expect(document.body.textContent).not.toContain("later");
		// Another editor saved `later` meanwhile: the first Force delete approves only `first`, and is refused.
		await clickButton(translate("worktreeClose.forceDelete"));
		await flush();
		expect(document.body.textContent).toContain("later");
		await clickButton(translate("worktreeClose.forceDelete"));
		const removals = commandForTab.mock.calls
			.filter(([, command]) => command.type === "worktree_remove")
			.map(([, command]) => command as { approvedIdentity?: unknown; approvedWork?: unknown; force?: boolean });
		expect(removals.map(command => [command.force, command.approvedIdentity, command.approvedWork])).toEqual([
			[true, IDENTITY, opened],
			[true, IDENTITY, now],
		]);
		expect(useUiStore.getState().worktreeClosePrompt).toBeNull();
	});
});
