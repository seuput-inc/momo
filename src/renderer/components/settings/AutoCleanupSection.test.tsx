/**
 * Settings › This computer › Automatic cleanup: the first run's preview shows exactly what would be deleted and is
 * marked seen only once shown; the status line says the last run and the next; Run rules now and each switch go
 * through `resources:act`; the sentence about branches is there; a project's override is offered.
 */
import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { ResourcesAction } from "../../../shared/ipc-types";
import { autoCleanupFixture } from "../../dev-harness/fixture-resources";
import { loadLocale, setLanguageOverride } from "../../lib/i18n";
import { flushTimeout as flush } from "../../test-support/clock";
import { mountWithI18n } from "../../test-support/dom-fixture";
import { AutoCleanupSection } from "./AutoCleanupSection";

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

let seen = false;
const act$ = vi.fn(async (action: ResourcesAction) => {
	if (action.kind === "cleanupPreviewSeen") seen = true;
	return { kind: "autoCleanup", report: autoCleanupFixture(action.kind === "cleanupRunNow" || seen) };
});
const sessions = { use: vi.fn(async () => autoCleanupFixture(seen)), act: act$ };
Object.assign(window as unknown as Record<string, unknown>, { omp: { sessions } });

let root: Root | null = null;
function mount(): Promise<void> {
	root = createRoot(document.body as unknown as Element);
	return mountWithI18n(root, <AutoCleanupSection />);
}
const all = (selector: string) => [...document.body.querySelectorAll(selector)] as unknown as HTMLElement[];
const one = (selector: string) => all(selector)[0];
async function click(element: Element | null | undefined): Promise<void> {
	await act(async () => (element as HTMLElement).dispatchEvent(new Event("click", { bubbles: true })));
	await flush();
}

afterEach(async () => {
	await act(async () => root?.unmount());
	root = null;
	while (document.body.firstChild) document.body.removeChild(document.body.firstChild);
	act$.mockClear();
	setLanguageOverride(null);
	seen = false;
});

describe("Automatic cleanup settings", () => {
	it("shows the first run's preview, naming each workspace it would delete, and only then marks it seen", async () => {
		await mount();
		const preview = one("[data-auto-cleanup-preview]")?.textContent ?? "";
		expect(preview).toContain("From the next run, the rules delete these workspaces for good:");
		expect(preview).toContain("momo-flaky-sidebar · merged · 1.2 GB");
		expect(preview).toContain("momo-nightly-routine · finished automation");
		expect(preview).not.toContain("momo-env-only");
		expect(act$).toHaveBeenCalledWith({ kind: "cleanupPreviewSeen", run: "preview-1" });
		expect(one("[data-auto-cleanup-status]")?.textContent).toContain("deleted nothing: it only listed 2 workspaces");
	});

	it("keeps preview and run summaries out of the deletion journal on older hosts", async () => {
		await mount();
		const toggle = one("[data-cleanup-history] button");
		expect(toggle.getAttribute("aria-expanded")).toBe("false");
		await click(toggle);
		expect(toggle.getAttribute("aria-expanded")).toBe("true");
		expect(one("[data-cleanup-history]").textContent).toContain("No deletions recorded.");
		expect(all("[data-cleanup-history] li")).toHaveLength(0);
		await click(toggle);
		await click(toggle);
		expect(act$).toHaveBeenCalledTimes(1);
	});

	it("separates the trigger, reason and both outcomes even when fields are missing", async () => {
		const report = autoCleanupFixture(true);
		for (const rule of Object.values(report.rules)) {
			if (typeof rule === "object") rule.enabled = false;
		}
		const at = Date.UTC(2026, 11, 30, 8, 12);
		const path = "C:\\demo\\worktrees\\layout";
		const commit = "abcde".repeat(8);
		report.removals = [
			{
				index: 3,
				at,
				path,
				branch: "topic",
				commit,
				trigger: "pressure",
				reason: "merged",
				folderRemoved: true,
				branchRemoved: false,
			},
			{ index: 2, repo: "/demo", branch: "old", folderRemoved: false, branchRemoved: true, trigger: "item-done" },
			{ index: 1, path: "/demo/kept", folderRemoved: false, reason: "future", trigger: "future" },
			{ index: 0, path: "/demo/detached", folderRemoved: true, branchRemoved: false },
		];
		sessions.use.mockResolvedValueOnce(report);
		await mount();
		expect(one("[data-auto-cleanup-run-now]")).toBeUndefined();
		await click(one("[data-cleanup-history] button"));
		const rows = all("[data-cleanup-history] li");
		expect(rows).toHaveLength(4);
		expect(rows[0].querySelector("time")?.getAttribute("datetime")).toBe(new Date(at).toISOString());
		for (const fragment of [
			path,
			commit,
			"Branch: topic",
			"Trigger: Low disk space · Reason: merged",
			"Folder: Deleted · Branch: Kept",
		]) {
			expect(rows[0].textContent).toContain(fragment);
		}
		expect(rows[0].querySelector("span")?.textContent).toBe("layout");
		expect(rows[1].textContent).toContain("Folder: Not applicable · Branch: Deleted");
		expect(rows[1].textContent).toContain("Repository: /demo");
		expect(rows[2].textContent).toContain("Trigger: Unknown · Reason: Unknown");
		expect(rows[2].textContent).toContain("Folder: Kept · Branch: Unknown");
		expect(rows[2].textContent).toContain("Commit: Unknown");
		expect(rows[3].textContent).toContain("Folder: Deleted · Branch: Not applicable");
		await loadLocale("ko");
		await act(async () => setLanguageOverride("ko"));
		expect(rows[0].textContent).toContain("계기: 디스크 공간 부족 · 이유: 병합됨");
		expect(rows[1].textContent).toContain("브랜치만 삭제");
		expect(rows[1].textContent).toContain("계기: 작업 완료");
		expect(rows[1].textContent).toContain("폴더: 해당 없음 · 브랜치: 삭제됨");
		expect(act$).not.toHaveBeenCalled();
	});

	it("keeps the expanded history and page size when a new deletion arrives", async () => {
		vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
		try {
			const report = autoCleanupFixture(true);
			report.moreRemovals = true;
			report.removals = Array.from({ length: 50 }, (_, i) => ({
				index: 50 - i,
				path: `/demo/${50 - i}`,
				folderRemoved: true,
			}));
			sessions.use.mockResolvedValueOnce(report).mockResolvedValueOnce({
				...report,
				removals: [{ index: 51, path: "/demo/new", folderRemoved: true }, ...report.removals.slice(0, 49)],
			});
			await mount();
			await click(one("[data-cleanup-history] button"));
			expect(one("[data-cleanup-history]").textContent).toContain("latest 50");
			expect(all("[data-cleanup-history] li")).toHaveLength(5);
			await click(all("[data-cleanup-history] button")[1]);
			expect(all("[data-cleanup-history] li")).toHaveLength(10);
			await act(async () => vi.advanceTimersByTime(15_000));
			await flush();
			const rows = all("[data-cleanup-history] li");
			expect(rows).toHaveLength(10);
			expect(rows[0].textContent).toContain("/demo/new");
			expect(rows[1].textContent).toContain("/demo/50");
			expect(act$).not.toHaveBeenCalled();
		} finally {
			vi.useRealTimers();
		}
	});

	it("runs the rules now, then says what the run deleted and when the next runs", async () => {
		seen = true;
		await mount();
		await click(one("[data-auto-cleanup-run-now]"));
		expect(act$).toHaveBeenCalledWith({ kind: "cleanupRunNow" });
		const status = one("[data-auto-cleanup-status]")?.textContent ?? "";
		expect(status).toContain("deleted 2 workspaces and freed");
		expect(status).toMatch(/Next run in \d+ min\./);
		expect(one("[data-auto-cleanup-preview]")).toBeUndefined();
	});

	it("reads the report again every 15 s while open, so another window's run shows, and stops once closed (review row 26)", async () => {
		vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
		let ranElsewhere = false;
		sessions.use.mockImplementation(async () => {
			const report = autoCleanupFixture(true);
			return ranElsewhere ? report : { ...report, runs: report.runs.slice(1) };
		});
		try {
			seen = true;
			await mount();
			expect(one("[data-auto-cleanup-status]")?.textContent).toContain(
				"deleted nothing: it only listed 2 workspaces",
			);
			ranElsewhere = true;
			await act(async () => vi.advanceTimersByTime(14_000));
			await flush();
			expect(one("[data-auto-cleanup-status]")?.textContent).toContain("deleted nothing");
			await act(async () => vi.advanceTimersByTime(1_000));
			await flush();
			expect(one("[data-auto-cleanup-status]")?.textContent).toContain("deleted 2 workspaces and freed");
			await act(async () => root?.unmount());
			root = null;
			const reads = sessions.use.mock.calls.length;
			await act(async () => vi.advanceTimersByTime(60_000));
			expect(sessions.use.mock.calls.length).toBe(reads);
		} finally {
			vi.useRealTimers();
			sessions.use.mockImplementation(async () => autoCleanupFixture(seen));
		}
	});

	it("has every rule's switch with the owner's defaults and the sentence about branches", async () => {
		seen = true;
		await mount();
		const checked = (id: string) => one(`#${id} [role='switch'], #${id} input`)?.getAttribute("aria-checked");
		expect(checked("auto-cleanup-merged")).toBe("true");
		expect(checked("auto-cleanup-unchanged")).toBe("true");
		expect(checked("auto-cleanup-inactive")).toBe("false");
		expect(one("[data-auto-cleanup-branch-note]")?.textContent).toContain(
			"Merged branches are deleted with their workspace. Unmerged branches are kept.",
		);
		expect(all("[data-auto-cleanup-projects] select")).toHaveLength(2);
		await click(one("#auto-cleanup-inactive [role='switch']"));
		const sent = act$.mock.calls.map(call => call[0]).find(action => action.kind === "cleanupRules");
		expect(sent).toMatchObject({ kind: "cleanupRules", rules: { inactive: { enabled: true, afterDays: 30 } } });
	});
});
