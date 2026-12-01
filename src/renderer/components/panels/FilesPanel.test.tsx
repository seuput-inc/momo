/**
 * The files toolbar's count says what it counts ("2 files", "2000+ files"), and
 * an empty project shows only its empty state, not a bare "0". A folder link
 * (`filesRevealPath`) expands, selects and clears. D29: a tree click opens a
 * preview tab, a double-click or Keep open keeps it, and kept tabs form a strip.
 * F02: ⌘-clicked rows move into a folder from its menu, and Undo moves back
 * exactly what moved.
 */

import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, expect, it } from "vitest";
import type { FsTreeEntry, IpcFsMutateResult, IpcFsMutation } from "../../../shared/ipc-types";
import { I18nProvider } from "../../lib/i18n";
import { setFocusedSessionRuntime } from "../../stores/session-runtime-context";
import { useTabsStore } from "../../stores/tabs";
import { useUiStore } from "../../stores/ui";
import { FilesPanel, gitDecorations, workspaceRelativePath } from "./FilesPanel";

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

let root: Root | null = null;

afterEach(async () => {
	if (root) await act(async () => root?.unmount());
	root = null;
	while (document.body.firstChild) document.body.removeChild(document.body.firstChild);
	useUiStore.setState({
		filesRevealPath: null,
		filePreviewPath: null,
		filePreviewLine: null,
		fileTabs: [],
		fileEditDirty: false,
		pendingFileSwitch: null,
	});
});

async function mount(
	entries: FsTreeEntry[],
	truncated = false,
	mutate?: (mutation: IpcFsMutation, tabId?: string) => Promise<IpcFsMutateResult>,
): Promise<HTMLElement> {
	Object.assign(window, {
		matchMedia: () => ({ matches: false, addEventListener: () => {}, removeEventListener: () => {} }),
		omp: {
			fs: {
				list: async () => ({ ok: true, entries, truncated }),
				stat: async () => ({ ok: true, mtimeMs: 1, size: 1, kind: "file" }),
				// The viewer's read never settles: these tests look at the header and strip only.
				read: () => Promise.withResolvers<never>().promise,
				mutate,
			},
		},
	});
	const container = document.createElement("div");
	document.body.appendChild(container);
	root = createRoot(container as unknown as globalThis.Element);
	await act(async () => {
		root?.render(
			<I18nProvider>
				<FilesPanel />
			</I18nProvider>,
		);
	});
	return container as unknown as HTMLElement;
}

const file = (path: string): FsTreeEntry => ({ kind: "file", name: path.split("/").at(-1) ?? path, path });

it("labels the file count and drops it for an empty project", async () => {
	const empty = await mount([]);
	expect(empty.querySelector("[data-file-count]")).toBeNull();
	await act(async () => root?.unmount());
	root = null;

	const two = await mount([file("plan.md"), { kind: "dir", name: "src", path: "src", children: [file("src/a.ts")] }]);
	expect(two.querySelector("[data-file-count]")?.textContent).toBe("2 files");
	await act(async () => root?.unmount());
	root = null;

	const capped = await mount([file("plan.md")], true);
	expect(capped.querySelector("[data-file-count]")?.textContent).toBe("1+ files");
});

it("maps a revealed folder onto the workspace tree", () => {
	expect(workspaceRelativePath("./src/lib/", "/repo")).toBe("src/lib");
	expect(workspaceRelativePath("/repo/src", "/repo/")).toBe("src");
	expect(workspaceRelativePath("/repo", "/repo")).toBe("");
	expect(workspaceRelativePath("/elsewhere/src", "/repo")).toBeNull();
	expect(workspaceRelativePath("/repository/src", "/repo")).toBeNull();
	expect(workspaceRelativePath("C:\\work\\app\\src\\", "C:\\work\\app")).toBe("src");
});

it("expands, selects and clears a revealed folder", async () => {
	useUiStore.setState({ filesRevealPath: "src/lib/" });
	const container = await mount([
		file("plan.md"),
		{
			kind: "dir",
			name: "src",
			path: "src",
			children: [{ kind: "dir", name: "lib", path: "src/lib", children: [file("src/lib/a.ts")] }],
		},
	]);
	await act(async () => {});
	const selected = container.querySelector('[role="treeitem"][aria-selected="true"]');
	expect(selected?.getAttribute("data-tree-id")).toBe("dir:src/lib");
	expect(selected?.getAttribute("tabindex")).toBe("0");
	expect(container.querySelector('[data-tree-id="file:src/lib/a.ts"]')).not.toBeNull();
	expect(useUiStore.getState().filesRevealPath).toBeNull();
});

it("marks git changes relative to the tab's folder, with dots on the folders above", () => {
	const changes = {
		isRepo: true,
		root: "/repo",
		base: "abc",
		truncated: false,
		files: [
			{ path: "app/src/a.ts", status: " M" },
			{ path: "app/new.ts", status: "??" },
			{ path: "app/b.ts", status: "A " },
			{ path: "app/c.ts", status: "UU" },
			{ path: "app/d.ts", status: "R " },
			{ path: "other/x.ts", status: " M" },
		],
	};
	const marks = gitDecorations(changes, "/repo/app");
	expect([...marks.files]).toEqual([
		["src/a.ts", "M"],
		["new.ts", "U"],
		["b.ts", "A"],
		["c.ts", "C"],
		["d.ts", "R"],
	]);
	expect([...marks.dirs]).toEqual(["src"]);
	expect(gitDecorations(changes, "C:\\elsewhere").files.size).toBe(0);
	expect(gitDecorations({ ...changes, root: "C:/repo" }, "C:\\repo\\app").files.get("src/a.ts")).toBe("M");
});

function button(container: HTMLElement, label: string): HTMLElement | null {
	return container.querySelector(`button[aria-label="${label}"]`);
}

async function press(target: Element | null, type: string, detail = 1): Promise<void> {
	await act(async () => {
		const event = new Event(type, { bubbles: true });
		Object.defineProperty(event, "detail", { value: detail });
		target?.dispatchEvent(event);
	});
}

it("opens a clicked file as the preview tab and keeps it on a double-click, Keep open or editing", async () => {
	const container = await mount([file("a.ts"), file("b.ts"), file("c.ts")]);
	await act(async () => {});
	const row = (path: string) => container.querySelector(`[data-tree-id="file:${path}"]`);

	await press(row("a.ts"), "click");
	expect(useUiStore.getState().fileTabs).toEqual([{ path: "a.ts", preview: true }]);
	expect(container.querySelector("[data-file-preview-title]")?.className).toContain("italic");
	// The double-click's second press lands on the viewer that replaced the tree.
	await press(container.querySelector("[data-file-preview-title]"), "mousedown", 2);
	expect(useUiStore.getState().fileTabs).toEqual([{ path: "a.ts", preview: false }]);
	expect(button(container, "Keep open")).toBeNull();

	await press(button(container, "Back to files"), "click");
	await press(row("b.ts"), "click");
	// A later single press is no double-click: the tab stays a preview.
	await press(container.querySelector("[data-file-preview-title]"), "mousedown", 1);
	await press(container.querySelector("[data-file-preview-title]"), "mousedown", 2);
	expect(useUiStore.getState().fileTabs).toEqual([
		{ path: "a.ts", preview: false },
		{ path: "b.ts", preview: true },
	]);
	const strip = container.querySelector("[role=tablist][data-file-tabs]");
	expect(strip?.getAttribute("aria-label")).toBe("Open files");
	expect(strip?.querySelector('[data-file-tab="b.ts"]')?.getAttribute("aria-selected")).toBe("true");

	await press(button(container, "Keep open"), "click");
	expect(useUiStore.getState().fileTabs.every(tab => !tab.preview)).toBe(true);

	await press(container.querySelector('[data-file-tab="a.ts"]'), "click");
	expect(useUiStore.getState().filePreviewPath).toBe("a.ts");
	await press(button(container, "Close b.ts"), "click");
	expect(useUiStore.getState().fileTabs).toEqual([{ path: "a.ts", preview: false }]);
	expect(container.querySelector("[data-file-tabs]")).toBeNull();

	await act(async () => useUiStore.getState().openFilePreview("c.ts"));
	await press(button(container, "Edit"), "click");
	expect(useUiStore.getState().fileTabs).toEqual([
		{ path: "a.ts", preview: false },
		{ path: "c.ts", preview: false },
	]);
});

it("moves ⌘-clicked rows into a folder from its menu and undoes exactly what moved (F02)", async () => {
	const calls: IpcFsMutation[] = [];
	const mutate = async (mutation: IpcFsMutation): Promise<IpcFsMutateResult> => {
		calls.push(mutation);
		if (mutation.op !== "move") return { ok: false, error: "unexpected" };
		return {
			ok: true,
			moves: mutation.items.map(({ path, parent }) =>
				// b.txt's name is taken in src: it stays, and undo must not try to move it back.
				path === "b.txt"
					? { path, code: "exists" as const, error: "A file with that name already exists" }
					: { path, to: `${parent ? `${parent}/` : ""}${path.split("/").at(-1)}` },
			),
		};
	};
	const container = await mount(
		[{ kind: "dir", name: "src", path: "src", children: [file("src/b.txt")] }, file("a.txt"), file("b.txt")],
		false,
		mutate,
	);
	await act(async () => {});
	const row = (id: string) => container.querySelector(`[data-tree-id="${id}"]`);
	// A browser's ⌘-click: the press, then the click, both with ⌘ held.
	const pick = async (id: string) =>
		act(async () => {
			for (const type of ["mousedown", "click"]) {
				const event = new Event(type, { bubbles: true });
				Object.defineProperty(event, "metaKey", { value: true });
				row(id)?.dispatchEvent(event);
			}
		});
	await pick("file:a.txt");
	await pick("file:b.txt");
	expect(useUiStore.getState().filePreviewPath).toBeNull();
	expect(container.querySelector("[data-files-picked]")?.textContent).toContain("2 selected");
	expect(row("file:a.txt")?.getAttribute("aria-selected")).toBe("true");
	expect(container.querySelector("[role=tree]")?.getAttribute("aria-multiselectable")).toBe("true");
	expect(button(container, "Undo move")?.hasAttribute("disabled")).toBe(true);

	await press(row("dir:src"), "contextmenu");
	const moveHere = [...document.querySelectorAll('[role="menuitem"]')].find(item =>
		item.textContent?.includes("Move 2 selected here"),
	);
	await press(moveHere ?? null, "click");
	await act(async () => {});
	expect(calls[0]).toEqual({
		op: "move",
		items: [
			{ path: "a.txt", parent: "src" },
			{ path: "b.txt", parent: "src" },
		],
	});
	expect(container.querySelector("[data-files-picked]")).toBeNull();

	await press(button(container, "Undo move"), "click");
	await act(async () => {});
	expect(calls[1]).toEqual({ op: "move", items: [{ path: "src/a.txt", parent: "" }] });
	expect(button(container, "Undo move")?.hasAttribute("disabled")).toBe(true);
});

it("moves rows dropped onto a folder, a file's folder or the space below the rows, and marks where they land (F02)", async () => {
	const calls: IpcFsMutation[] = [];
	const mutate = async (mutation: IpcFsMutation): Promise<IpcFsMutateResult> => {
		calls.push(mutation);
		return mutation.op === "move"
			? { ok: true, moves: mutation.items.map(({ path }) => ({ path, code: "exists" as const, error: "taken" })) }
			: { ok: false, error: "unexpected" };
	};
	const container = await mount(
		[{ kind: "dir", name: "src", path: "src", children: [file("src/b.ts")] }, file("a.txt")],
		false,
		mutate,
	);
	await act(async () => {});
	const tree = container.querySelector("[data-files-tree]");
	const drag = (type: string, target: Element | null, data: string) =>
		act(async () => {
			const event = new Event(type, { bubbles: true, cancelable: true });
			const types = ["application/x-momo-files-move"];
			Object.defineProperty(event, "dataTransfer", {
				value: { types, getData: (asked: string) => (types.includes(asked) ? data : ""), dropEffect: "none" },
			});
			target?.dispatchEvent(event);
		});
	const payload = JSON.stringify({ tabId: null, ids: ["file:a.txt"] });
	const folder = container.querySelector('[data-tree-id="dir:src"]');
	await drag("dragover", folder, "");
	expect(folder?.hasAttribute("data-tree-drop")).toBe(true);
	await drag("drop", folder, payload);
	expect(folder?.hasAttribute("data-tree-drop")).toBe(false);
	await drag(
		"drop",
		container.querySelector('[data-tree-id="file:a.txt"]'),
		JSON.stringify({ tabId: null, ids: ["file:src/b.ts"] }),
	);
	await drag("drop", tree, JSON.stringify({ tabId: null, ids: ["file:src/b.ts"] }));
	// Another tab's rows are never moved here.
	await drag("drop", folder, JSON.stringify({ tabId: "other", ids: ["file:a.txt"] }));
	expect(calls).toEqual([
		{ op: "move", items: [{ path: "a.txt", parent: "src" }] },
		{ op: "move", items: [{ path: "src/b.ts", parent: "" }] },
		{ op: "move", items: [{ path: "src/b.ts", parent: "" }] },
	]);
});

it("records a move that lands after a switch to another project in the project it started in, never the new one (F02)", async () => {
	const answers: Array<(result: IpcFsMutateResult) => void> = [];
	const calls: Array<[IpcFsMutation, string | undefined]> = [];
	const mutate = (mutation: IpcFsMutation, tabId?: string): Promise<IpcFsMutateResult> => {
		calls.push([mutation, tabId]);
		const { promise, resolve } = Promise.withResolvers<IpcFsMutateResult>();
		answers.push(resolve);
		return promise;
	};
	useTabsStore.setState({
		tabs: [
			{ id: "t1", cwd: "/project-a" },
			{ id: "t2", cwd: "/project-b" },
		] as never,
	});
	setFocusedSessionRuntime("t1");
	try {
		const container = await mount(
			[{ kind: "dir", name: "src", path: "src", children: [] }, file("a.txt")],
			false,
			mutate,
		);
		await act(async () => {});
		await press(container.querySelector('[data-tree-id="file:a.txt"]'), "contextmenu");
		await press(
			[...document.querySelectorAll('[role="menuitem"]')].find(item => item.textContent === "Select") ?? null,
			"click",
		);
		await press(container.querySelector('[data-tree-id="dir:src"]'), "contextmenu");
		await press(
			[...document.querySelectorAll('[role="menuitem"]')].find(item =>
				item.textContent?.includes("Move 1 selected here"),
			) ?? null,
			"click",
		);
		expect(calls).toEqual([[{ op: "move", items: [{ path: "a.txt", parent: "src" }] }, "t1"]]);
		// The person switches to project B before project A's host answers.
		await act(async () => {
			setFocusedSessionRuntime("t2");
			// The panel follows the focused tab on its next render (a store change it reads brings one).
			useTabsStore.setState({
				tabs: [
					{ id: "t1", cwd: "/project-a/" },
					{ id: "t2", cwd: "/project-b" },
				] as never,
			});
		});
		await act(async () => {
			answers[0]?.({ ok: true, moves: [{ path: "a.txt", to: "src/a.txt", id: "1:2" }] });
		});
		await act(async () => {});
		expect(container.querySelector("[data-files-tree]")?.closest(".omp-explorer")?.textContent).toContain(
			"project-b",
		);
		// Project B's history is empty: its Undo cannot move B's src/a.txt.
		expect(button(container, "Undo move")?.hasAttribute("disabled")).toBe(true);
		await press(button(container, "Undo move"), "click");
		expect(calls).toHaveLength(1);
	} finally {
		setFocusedSessionRuntime(null);
		useTabsStore.setState({ tabs: [] });
	}
});
