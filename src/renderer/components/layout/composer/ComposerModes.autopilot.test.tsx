/** The Autopilot command opens the start form or the live run independently of Run settings. */

import { parseHTML } from "linkedom";
import { act, type ReactElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, type Mock, vi } from "vitest";
import type {
	AutopilotAction,
	AutopilotBranchInfo,
	AutopilotStatus,
} from "../../../../../resources/gui-bridge/modes/autopilot-contracts";
import type { RpcResponse } from "../../../../shared/rpc-types";
import { translate } from "../../../lib/i18n";
import { useAutopilotStore } from "../../../stores/autopilot";
import { useSessionStore } from "../../../stores/session";
import { setFocusedSessionRuntime } from "../../../stores/session-runtime-context";
import { useTabsStore } from "../../../stores/tabs";
import { useUiStore } from "../../../stores/ui";
import { flushTimeout as flush } from "../../../test-support/clock";
import { createDomRoot, mountWithI18n } from "../../../test-support/dom-fixture";
import { ComposerModes } from "./ComposerModes";

const { document, window, Event, HTMLElement, Node } = parseHTML("<html><body></body></html>");

const globals = globalThis as Record<string, unknown>;
globals.document = document;
globals.window = window;
globals.Event = Event;
globals.HTMLElement = HTMLElement;
globals.Node = Node;
globals.IS_REACT_ACT_ENVIRONMENT = true;
globals.requestAnimationFrame = (callback: () => void) => setTimeout(callback, 0);

const elementPrototype = HTMLElement.prototype as unknown as Record<string, unknown>;
if (typeof elementPrototype.focus !== "function") elementPrototype.focus = () => {};

interface TestElement {
	textContent: string | null;
	disabled?: boolean;
	remove: () => void;
	className: string;
	click: () => void;
	getAttribute: (name: string) => string | null;
}

function success(data: unknown): RpcResponse {
	return { type: "response", command: "test", success: true, data };
}

let setAutopilot: Mock<(action: AutopilotAction) => Promise<RpcResponse>>;
let gitStatus: { isRepo: boolean };

function installMockOmp(): void {
	gitStatus = { isRepo: true };
	setAutopilot = vi.fn(async () => success({ active: true, tabId: "new-tab" }));
	const events = new Proxy({}, { get: () => vi.fn(() => () => {}) });
	(window as unknown as { omp: unknown }).omp = {
		rpc: {
			getSettings: vi.fn(async () => success({ values: {} })),
			getGitStatus: vi.fn(async () => success(gitStatus)),
			setAutopilot,
		},
		prefs: { get: vi.fn(async () => undefined), set: vi.fn(async () => {}) },
		events,
	};
}

let container: HTMLElement;
let root: Root;

function mount(element: ReactElement): Promise<void> {
	({ root, container } = createDomRoot(document, createRoot));
	return mountWithI18n(root, element);
}

afterEach(async () => {
	if (root) {
		await act(async () => {
			root.unmount();
		});
	}
	container?.remove();
	document.body.innerHTML = "";
	useSessionStore.getState().reset();
	useAutopilotStore.getState().reset();
	useUiStore.setState({ modesOpen: false, modesTab: null, panelVisible: false, panelTab: "diff" });
});

function $(selector: string): TestElement | null {
	return document.querySelector(selector) as unknown as TestElement | null;
}

const running: AutopilotStatus = {
	active: true,
	state: "running",
	cycle: 7,
	now: { n: 7, area: "performance", startedAt: 1 },
	branch: "autopilot/2026-10-17",
};

function live(status: AutopilotStatus): void {
	useAutopilotStore.getState().apply(status);
	// The run is a Goal underneath: the Goal chip must not show it.
	useSessionStore.setState({ goal: { objective: "Autopilot: keep developing" }, goalState: { status: "active" } });
}

describe("Autopilot start sheet", () => {
	async function openSheet(): Promise<void> {
		await act(async () => useUiStore.getState().openModes("autopilot"));
		// The mode's form is its own chunk (ComposerModes.tsx).
		await act(() => vi.dynamicImportSettled());
		await flush();
	}

	it("shows a live run on the work board from the Autopilot command", async () => {
		installMockOmp();
		live(running);
		await mount(<ComposerModes />);
		await openSheet();
		const before = useUiStore.getState().workBoardReveal?.seq ?? 0;
		await act(async () => $("button[data-autopilot-open-screen]")?.click());
		expect(useUiStore.getState().workBoardReveal?.seq).toBe(before + 1);
		expect(useUiStore.getState().panelVisible).toBe(false);
		expect(useUiStore.getState().modesOpen).toBe(false);
	});

	it("sends only what the user chose: Start on the closed sheet leaves shipping, fan-out and ceilings to main", async () => {
		installMockOmp();
		await mount(<ComposerModes />);
		await openSheet();
		expect($("[data-autopilot-warning]")?.textContent).toContain(translate("input.approval.yoloConfirmBody"));
		expect($("[data-autopilot-warning]")?.textContent).toContain(translate("autopilot.sheet.worktreeNote"));
		await act(async () => $("button[data-autopilot-start]")?.click());
		await flush();
		expect(setAutopilot).toHaveBeenCalledTimes(1);
		const action = setAutopilot.mock.calls[0]?.[0];
		expect(action).toEqual({ action: "start" });
	});

	it("sends a shipping level picked in Advanced", async () => {
		installMockOmp();
		await mount(<ComposerModes />);
		await openSheet();
		const local = [...document.querySelectorAll("[data-autopilot-sheet] [role='tab']")].find(
			tab => tab.textContent === translate("autopilot.ship.preset.local"),
		) as unknown as HTMLElement | undefined;
		await act(async () => local?.click());
		await act(async () => $("button[data-autopilot-start]")?.click());
		await flush();
		expect(setAutopilot.mock.calls[0]?.[0]).toEqual({ action: "start", preset: "local" });
	});

	it("is one dense row per setting: no paragraphs, a short warning line, the details behind (i) glyphs", async () => {
		installMockOmp();
		await mount(<ComposerModes />);
		await openSheet();
		const count = (selector: string) => document.querySelectorAll(`[data-autopilot-sheet] ${selector}`).length;
		// Descriptions ride tooltips; the only paragraph left sits inside the closed ceilings disclosure.
		expect(count("p:not(details p)")).toBe(0);
		expect(count("[data-setting-row]")).toBeGreaterThanOrEqual(2);
		expect(count("[data-setting-info]")).toBeGreaterThanOrEqual(2);
		expect($("[data-autopilot-warning] .truncate")?.textContent).toBe(translate("autopilot.sheet.warningShort"));
		// The release procedure is a glyph with the sentence as its name, not a line of text.
		expect($("button[data-autopilot-no-procedure]")?.getAttribute("aria-label")).toBe(
			translate("autopilot.ship.noProcedure"),
		);
		expect(document.body.textContent).not.toContain("Changes apply to the current session immediately.");
		expect($("[data-settings-advanced]")?.getAttribute("open")).toBeNull();
	});

	it("shows only Start with Advanced closed; shipping, branch and focus sit in that one disclosure, and no guide box or backlog", async () => {
		installMockOmp();
		useAutopilotStore.getState().apply({
			active: false,
			branches: { repo: "/work/app", remote: "origin", defaultBranch: "main", current: "main" },
		});
		await mount(<ComposerModes />);
		await openSheet();
		const sheet = $("[data-autopilot-sheet]") as unknown as Element;
		const advanced = sheet.querySelectorAll("[data-settings-advanced]");
		expect(advanced).toHaveLength(1);
		expect(advanced[0]?.getAttribute("open")).toBeNull();
		const rows = [...sheet.querySelectorAll("[data-setting-row]")];
		const outside = rows.filter(row => !row.closest("[data-settings-advanced]")).map(row => row.textContent ?? "");
		const inside = rows.filter(row => row.closest("[data-settings-advanced]")).map(row => row.textContent ?? "");
		const has = (list: string[], key: string) => list.some(text => text.includes(translate(key)));
		expect(outside).toHaveLength(0);
		expect(sheet.querySelector("[data-autopilot-guide]")).toBeNull();
		for (const key of ["autopilot.sheet.ship", "autopilot.sheet.branch", "autopilot.sheet.focus"]) {
			expect(has(inside, key), `${key} inside`).toBe(true);
		}
		// No text box at all: what the run should do first is typed into the composer once it runs.
		expect(sheet.querySelectorAll("textarea")).toHaveLength(0);
		// Nothing to cap or limit: no parallel picker, no ceilings, no remote field.
		expect(sheet.querySelectorAll("select")).toHaveLength(0);
		expect(sheet.querySelectorAll("input[type='number']")).toHaveLength(0);
		expect($("button[data-autopilot-start]")).not.toBeNull();
	});

	it("opens Shipping on Automatic and says where the run will push", async () => {
		installMockOmp();
		useAutopilotStore.getState().apply({
			active: false,
			branches: { repo: "/work/app", remote: "origin", defaultBranch: "main", current: "main" },
		});
		await mount(<ComposerModes />);
		await openSheet();
		const selected = document.querySelector("[data-autopilot-sheet] [role='tab'][aria-selected='true']");
		expect(selected?.textContent).toBe(translate("autopilot.ship.preset.auto"));
		expect(document.body.textContent).toContain(
			translate("autopilot.ship.preset.auto.descRemote", { remote: "origin" }),
		);
	});

	it("holds Start back only outside a git repository: a Goal in this tab does not touch the run's own new tab", async () => {
		installMockOmp();
		gitStatus.isRepo = false;
		await mount(<ComposerModes />);
		await openSheet();
		expect(document.body.textContent).toContain(translate("autopilot.sheet.blocked.notRepo"));
		expect($("button[data-autopilot-start]")?.disabled).toBe(true);
		await act(async () => root.unmount());

		gitStatus.isRepo = true;
		useSessionStore.setState({
			goal: { objective: "ship it" },
			goalState: { status: "active" },
		});
		await mount(<ComposerModes />);
		await openSheet();
		expect($("button[data-autopilot-start]")?.disabled).toBe(false);
	});

	it("allows Start on supported non-OMP backends and blocks generic_pty with a clear notice", async () => {
		installMockOmp();
		for (const backend of [
			{ kind: "direct_api", provider: "anthropic" },
			{ kind: "provider_cli", provider: "claude_code" },
			{ kind: "provider_cli", provider: "codex" },
			{ kind: "provider_cli", provider: "antigravity" },
		] as const) {
			useTabsStore.setState({
				tabs: [{ id: "t-non-omp", cwd: "/repo", status: "ready", kind: "agent", unreadDone: false, backend }],
				activeTabId: "t-non-omp",
			} as never);
			setFocusedSessionRuntime("t-non-omp");
			await mount(<ComposerModes />);
			await openSheet();
			expect($("button[data-autopilot-start]")?.disabled).toBe(false);
			await act(async () => root.unmount());
		}

		useTabsStore.setState({
			tabs: [
				{
					id: "t-pty",
					cwd: "/repo",
					status: "ready",
					kind: "agent",
					unreadDone: false,
					backend: { kind: "provider_cli", provider: "generic_pty" },
				},
			],
			activeTabId: "t-pty",
		} as never);
		setFocusedSessionRuntime("t-pty");
		await mount(<ComposerModes />);
		await openSheet();
		expect(document.body.textContent).toContain(translate("autopilot.sheet.blocked.unsupportedBackend"));
		expect($("button[data-autopilot-start]")?.disabled).toBe(true);
		setFocusedSessionRuntime(null);
	});

	it("starts from a paired host's tab: the host runs it and this device opens the run's session", async () => {
		installMockOmp();
		setAutopilot.mockImplementation(async () =>
			success({ active: true, tabId: "host-tab", sessionPath: "/host/sessions/run.jsonl" }),
		);
		const openTab = vi.fn(async () => "view-tab");
		useTabsStore.setState({
			tabs: [{ id: "t1", cwd: "/host/repo", status: "ready", kind: "agent", unreadDone: false, device: "host-1" }],
			activeTabId: "t1",
			openTab,
		} as never);
		setFocusedSessionRuntime("t1");
		try {
			await mount(<ComposerModes />);
			await openSheet();
			expect(document.body.textContent).not.toContain("paired");
			expect($("button[data-autopilot-start]")?.disabled).toBe(false);
			await act(async () => $("button[data-autopilot-start]")?.click());
			await flush();
			expect(setAutopilot).toHaveBeenCalledTimes(1);
			expect(openTab).toHaveBeenCalledWith({ sessionPath: "/host/sessions/run.jsonl", device: "host-1" });
		} finally {
			setFocusedSessionRuntime(null);
		}
	});

	it("sends no guide: the app builds or completes AUTOPILOT.md itself at Start", async () => {
		installMockOmp();
		useAutopilotStore.getState().apply({ active: false });
		await mount(<ComposerModes />);
		await openSheet();
		await flush();
		expect(setAutopilot).not.toHaveBeenCalled();
		await act(async () => $("button[data-autopilot-start]")?.click());
		await flush();
		expect(setAutopilot.mock.calls.map(call => call[0])).toEqual([{ action: "start" }]);
	});

	describe("the Branch row", () => {
		const branches = (over: Partial<AutopilotBranchInfo> = {}): AutopilotBranchInfo => ({
			repo: "/work/app",
			remote: "origin",
			defaultBranch: "main",
			current: "dev",
			...over,
		});
		const seed = (info: AutopilotBranchInfo | undefined) =>
			useAutopilotStore.getState().apply({ active: false, ...(info ? { branches: info } : {}) });
		const startAction = () => setAutopilot.mock.calls.find(call => call[0].action === "start")?.[0];

		async function startNow(): Promise<void> {
			await act(async () => $("button[data-autopilot-start]")?.click());
			await flush();
		}

		it("shows the folder's own branch as one plain line, no list, no other name, and sends no branch", async () => {
			installMockOmp();
			// Whatever an earlier release remembered names no branch here.
			(window as unknown as { omp: { prefs: { get: Mock } } }).omp.prefs.get.mockResolvedValue({
				"/work/app": { kind: "existing", name: "feature/login" },
			});
			seed(branches());
			await mount(<ComposerModes />);
			await openSheet();
			const row = $("[data-autopilot-branch]");
			expect(row?.textContent).toBe("dev");
			expect(document.querySelectorAll("[data-autopilot-sheet] select, [data-autopilot-sheet] option")).toHaveLength(
				0,
			);
			expect($("input[data-autopilot-branch-name]")).toBeNull();
			expect(document.body.textContent).not.toContain("feature/login");
			expect(document.body.textContent).not.toMatch(/autopilot\/\d{4}/);
			// A description rides a tooltip glyph, never a paragraph.
			expect(document.querySelectorAll("[data-autopilot-sheet] p:not(details p)")).toHaveLength(0);
			await startNow();
			expect(startAction()).not.toHaveProperty("branch");
			const prefs = (window as unknown as { omp: { prefs: { set: Mock } } }).omp.prefs.set;
			expect(prefs).not.toHaveBeenCalledWith("autopilotBranch", expect.anything());
		});

		it("has no row on a detached folder or before git answered", async () => {
			installMockOmp();
			seed(branches({ current: null }));
			await mount(<ComposerModes />);
			await openSheet();
			expect($("[data-autopilot-branch]")).toBeNull();
			expect($("button[data-autopilot-start]")?.disabled).toBe(false);
		});

		it("reads the branch again when the sheet opens: the status the tab hydrated with may be old", async () => {
			installMockOmp();
			(window as unknown as { omp: { rpc: Record<string, unknown> } }).omp.rpc.getAutopilot = vi.fn(async () =>
				success({ active: false, branches: branches({ current: "feature/new" }) }),
			);
			seed(branches());
			await mount(<ComposerModes />);
			await openSheet();
			await flush();
			expect($("[data-autopilot-branch]")?.textContent).toBe("feature/new");
		});
	});

	it("shows the run's controls instead of the sheet while a run is live", async () => {
		installMockOmp();
		live(running);
		await mount(<ComposerModes />);
		await openSheet();
		expect($("[data-autopilot-run]")).not.toBeNull();
		expect($("button[data-autopilot-start]")).toBeNull();
		await act(async () => $("button[data-autopilot-ship-stop]")?.click());
		expect(setAutopilot).toHaveBeenCalledWith({ action: "stop_after_ship", enabled: true });
	});
});
