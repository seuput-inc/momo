/**
 * Wave 2's manual actions in the Resources popover: the Clean up list names every protection that keeps a
 * workspace and offers Remove only where none does; Remove, Sleep workspace and End each open a confirm that names what
 * goes or stops and what is kept, and only its confirm acts; Cancel acts on nothing.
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

const act$ = vi.fn(async (action: ResourcesAction) =>
	action.kind === "remove"
		? { kind: "removed", path: action.path, savedId: "s1", branch: "fix/flaky-sidebar", savedBranch: "momo/saved/x" }
		: { kind: "failed", message: "test" },
);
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

	it("checks only when asked, offers Remove only where nothing keeps a workspace, and names each protection", async () => {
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
		]);
		const kept = one(
			"[data-resources-candidate='/Users/me/.omp/wt/momo-settings-dark-mode'] [data-resources-kept-by]",
		);
		expect(kept?.textContent).toBe("Kept: agent running, a tab is open in it, uncommitted changes, unpushed commits");
		expect(
			one("[data-resources-candidate='/Users/me/.omp/wt/momo-env-only'] [data-resources-kept-by]")?.textContent,
		).toBe("Kept: ignored files like .env");
	});

	it("removes only from its confirm, which names the folder, its size and what is kept", async () => {
		await mount(<CleanupSection sizes={sizes} />);
		await click(one("[data-resources-cleanup-check]"));
		await click(one("[data-resources-remove]"));
		const confirm = one("[data-resources-remove-confirm]");
		expect(confirm?.textContent).toContain("/Users/me/.omp/wt/momo-flaky-sidebar (1.2 GB)");
		expect(confirm?.textContent).toContain("Kept: the branch fix/flaky-sidebar and a saved copy");
		expect(act$).not.toHaveBeenCalled();
		await click(buttonNamed("Cancel"));
		expect(act$).not.toHaveBeenCalled();
		await click(one("[data-resources-remove]"));
		await click(buttonNamed("Save and remove"));
		expect(act$).toHaveBeenCalledTimes(1);
		expect(act$.mock.calls[0]?.[0]).toMatchObject({ kind: "remove", path: "/Users/me/.omp/wt/momo-flaky-sidebar" });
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
