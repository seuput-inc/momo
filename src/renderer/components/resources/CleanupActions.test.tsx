/**
 * The manual actions in the Resources popover: the Clean up list names every protection on a workspace and offers
 * Delete only where nothing running or open keeps it; Delete says the folder is gone for good and what is kept, and work
 * that exists nowhere else needs a second confirm naming it; Sleep workspace and End each open a confirm that names
 * what stops and what is kept, and only its confirm acts; Cancel acts on nothing.
 */
import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { ResourcesAction } from "../../../shared/ipc-types";
import { cleanupFixture, resourceUsageFixture, spaceStateFixture } from "../../dev-harness/fixture-resources";
import { I18nProvider } from "../../lib/i18n";
import { CleanupSection } from "./CleanupSection";
import { MemoryPane } from "./MemoryPane";
import ResourcesPopover from "./ResourcesPopover";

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

/** The env-only workspace holds work nowhere else: the core lists it (9 ignored files) and asks again. */
const ENV_WORK = {
	dirty: [],
	ignored: Array.from({ length: 9 }, (_, n) => ({
		path: n === 0 ? ".env" : `local/${n}.db`,
		size: 10,
		modifiedMs: 1,
	})),
	ignoredComplete: true,
	commits: ["c1aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "c2bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"],
	submodules: false,
	locked: false,
};
/** Who the core read the env-only workspace as: the second confirm carries it back (re-review B4). */
const ENV_IDENTITY = {
	path: "/Users/me/.omp/wt/momo-env-only",
	primary: "/Users/me/src/momo",
	admin: "/Users/me/src/momo/.git/worktrees/momo-env-only",
	head: "c2bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
	branch: "spike/env",
	tip: "c2bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
};
const act$ = vi.fn(async (action: ResourcesAction) => {
	if (action.kind !== "remove") return { kind: "failed", message: "test" };
	if (action.path.endsWith("momo-env-only") && !action.approvedWork)
		return {
			kind: "kept",
			path: action.path,
			blockers: ["ignored-files"],
			needsApproval: ["ignored-files"],
			work: ENV_WORK,
			identity: ENV_IDENTITY,
			branchKept: true,
		};
	return { kind: "removed", path: action.path, branch: "fix/flaky-sidebar", branchDeleted: true };
});
const sessions = {
	use: vi.fn(async (view?: unknown) => {
		if (view === "workspaces") return resourceUsageFixture();
		if (typeof view === "object" && view !== null && "cleanup" in view) return cleanupFixture();
		return spaceStateFixture();
	}),
	act: act$,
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
const one = (selector: string) => all(selector)[0];
async function click(element: Element | null | undefined): Promise<void> {
	await act(async () => (element as HTMLElement).dispatchEvent(new Event("click", { bubbles: true })));
	await flush();
}
const buttonNamed = (name: string) => all("button").find(button => button.textContent?.trim() === name);

afterEach(async () => {
	await act(async () => root?.unmount());
	root = null;
	while (document.body.firstChild) document.body.removeChild(document.body.firstChild);
	act$.mockClear();
	sessions.use.mockClear();
});

describe("Clean up (Storage tab)", () => {
	const sizes = spaceStateFixture().snapshot?.analysis.worktrees ?? [];

	it("checks only when asked, offers Delete only where nothing running or open keeps it, and names each protection", async () => {
		await mount(<CleanupSection sizes={sizes} />);
		expect(sessions.use).not.toHaveBeenCalled();
		await click(one("[data-resources-cleanup-check]"));
		const rows = all("[data-resources-candidate]");
		// The main checkout is never listed as a candidate.
		expect(rows.map(row => row.getAttribute("data-resources-candidate"))).toEqual([
			"/Users/me/.omp/wt/momo-flaky-sidebar",
			"/Users/me/.omp/wt/momo-settings-dark-mode",
			"/Users/me/.omp/wt/momo-env-only",
		]);
		expect(all("[data-resources-remove]").map(button => button.getAttribute("data-resources-remove"))).toEqual([
			"/Users/me/.omp/wt/momo-flaky-sidebar",
			"/Users/me/.omp/wt/momo-env-only",
		]);
		const kept = one(
			"[data-resources-candidate='/Users/me/.omp/wt/momo-settings-dark-mode'] [data-resources-kept-by]",
		);
		expect(kept?.textContent).toBe("Kept: agent running, a tab is open in it");
		expect(
			one("[data-resources-candidate='/Users/me/.omp/wt/momo-env-only'] [data-resources-needs-review]")?.textContent,
		).toBe("Asks again before deleting: ignored files like .env");
	});

	it("deletes only from its confirm, which says the folder is gone for good, its size and what is kept", async () => {
		await mount(<CleanupSection sizes={sizes} />);
		await click(one("[data-resources-cleanup-check]"));
		await click(one("[data-resources-remove]"));
		const confirm = one("[data-resources-remove-confirm]");
		expect(confirm?.textContent).toContain(
			"This deletes the folder /Users/me/.omp/wt/momo-flaky-sidebar (1.2 GB) for good. It can't be brought back.",
		);
		expect(confirm?.textContent).toContain("Its branch fix/flaky-sidebar is merged, so it is deleted too.");
		expect(confirm?.textContent).not.toContain("saved");
		expect(act$).not.toHaveBeenCalled();
		await click(buttonNamed("Cancel"));
		expect(act$).not.toHaveBeenCalled();
		await click(one("[data-resources-remove]"));
		await click(buttonNamed("Delete"));
		expect(act$).toHaveBeenCalledTimes(1);
		expect(act$.mock.calls[0]?.[0]).toMatchObject({
			kind: "remove",
			path: "/Users/me/.omp/wt/momo-flaky-sidebar",
		});
	});

	it("asks a second time with the exact work the core read, and approves exactly that (rows 09, 28)", async () => {
		await mount(<CleanupSection sizes={sizes} />);
		await click(one("[data-resources-cleanup-check]"));
		await click(one("[data-resources-remove='/Users/me/.omp/wt/momo-env-only']"));
		expect(one("[data-resources-remove-confirm]")?.textContent).toContain("Kept: the branch spike/env.");
		await click(buttonNamed("Delete"));
		// The first Delete asks the core, which keeps it and lists the work.
		expect(act$.mock.calls[0]?.[0]).toMatchObject({ kind: "remove", path: "/Users/me/.omp/wt/momo-env-only" });
		expect(act$.mock.calls[0]?.[0]).not.toHaveProperty("approvedWork");
		const text = one("[data-resources-force-confirm]")?.textContent ?? "";
		// Every file counted, and commits the kept branch holds are not called lost.
		expect(text).toContain("9 files git ignores that have no other copy");
		expect(text).toContain("2 commits on no remote: the branch spike/env stays and keeps them");
		// Re-review B7: every name and every commit Delete anyway covers is there to read, none cut off.
		const listed = all("[data-resources-force-confirm] [data-resources-approved-item]").map(item =>
			item.textContent?.trim(),
		);
		for (const file of ENV_WORK.ignored) expect(listed).toContain(file.path);
		for (const commit of ENV_WORK.commits) expect(listed.some(item => item && commit.startsWith(item))).toBe(true);
		expect(text).not.toContain("more");
		await click(buttonNamed("Delete anyway"));
		expect(act$.mock.calls[1]?.[0]).toMatchObject({
			kind: "remove",
			path: "/Users/me/.omp/wt/momo-env-only",
			approved: ["ignored-files"],
			approvedWork: ENV_WORK,
			approvedIdentity: ENV_IDENTITY,
		});
	});
});

describe("Sleep workspace and End (Memory tab)", () => {
	it("asks before sleeping a workspace, naming what stays awake", async () => {
		await mount(<MemoryPane />);
		await click(one("[data-resource-sleep='/work/momo']"));
		expect(one("[data-resource-confirm]")?.textContent).toContain("Terminals keep running.");
		expect(act$).not.toHaveBeenCalled();
		await click(buttonNamed("Sleep"));
		expect(act$.mock.calls[0]?.[0]).toEqual({ kind: "sleep", path: "/work/momo" });
	});

	it("ends a picked chat's processes by name, keeping the chat itself", async () => {
		await mount(<MemoryPane />);
		await click(one("[data-resource-workspace='/work/momo'] button"));
		await click(one("[data-resource-end-session]"));
		const text = one("[data-resource-confirm]")?.textContent ?? "";
		expect(text).toContain("node.exe (4122)");
		expect(text).not.toContain("bun.exe");
		expect(text).toContain("The chat itself keeps running");
		await click(buttonNamed("End processes"));
		expect(act$.mock.calls[0]?.[0]).toEqual({ kind: "endSession", tag: "a".repeat(32), picked: true, ompPid: 4101 });
	});

	it("ends what closed sessions left only from its confirm", async () => {
		await mount(<MemoryPane />);
		await click(one("[data-resource-end-closed]"));
		expect(one("[data-resource-confirm]")?.textContent).toContain("next-server (5101)");
		await click(buttonNamed("Cancel"));
		expect(act$).not.toHaveBeenCalled();
		await click(one("[data-resource-end-closed]"));
		await click(buttonNamed("End processes"));
		expect(act$.mock.calls[0]?.[0]).toEqual({ kind: "endAll" });
	});
});

describe("a confirm over the popover", () => {
	it("tells the popover to step aside while its confirm is open, and to come back after", async () => {
		const confirming = vi.fn();
		await mount(<ResourcesPopover onConfirming={confirming} />);
		await click(one("[data-resource-sleep='/work/momo']"));
		expect(confirming).toHaveBeenLastCalledWith(true);
		await click(buttonNamed("Cancel"));
		expect(confirming).toHaveBeenLastCalledWith(false);
	});
});
