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
import { I18nProvider } from "../../lib/i18n";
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
async function flush(): Promise<void> {
	await act(async () => {
		const { promise, resolve } = Promise.withResolvers<void>();
		setTimeout(resolve, 0);
		await promise;
	});
}
async function mount(): Promise<void> {
	root = createRoot(document.body as unknown as Element);
	await act(async () =>
		root?.render(
			<I18nProvider>
				<AutoCleanupSection />
			</I18nProvider>,
		),
	);
	await flush();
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
