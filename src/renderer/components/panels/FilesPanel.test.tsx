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
import { afterEach, expect, it, onTestFinished, vi } from "vitest";
import type { FsTreeEntry, IpcFsChanged, IpcFsMutateResult, IpcFsMutation } from "../../../shared/ipc-types";
import { quietBots } from "../../dev-harness/fixture-quiet-bot";
import { I18nProvider } from "../../lib/i18n";
import { useBotsStore } from "../../stores/bots";
import { setFocusedSessionRuntime } from "../../stores/session-runtime-context";
import { useTabsStore } from "../../stores/tabs";
import { useToastStore } from "../../stores/toast";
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
/** The panels' ears for `fs:changed`, another window's or page's write. */
const fsChanged = new Set<(change: IpcFsChanged) => void>();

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
	entries: FsTreeEntry[] | (() => FsTreeEntry[]),
	truncated = false,
	mutate?: (mutation: IpcFsMutation, tabId?: string) => Promise<IpcFsMutateResult>,
): Promise<HTMLElement> {
	Object.assign(window, {
		matchMedia: () => ({ matches: false, addEventListener: () => {}, removeEventListener: () => {} }),
		omp: {
			fs: {
				// A function answers what the folder holds at each read, as a real list does after a change.
				list: async () => ({ ok: true, entries: typeof entries === "function" ? entries() : entries, truncated }),
				stat: async () => ({ ok: true, mtimeMs: 1, size: 1, kind: "file" }),
				// The viewer's read never settles: these tests look at the header and strip only.
				read: () => Promise.withResolvers<never>().promise,
				mutate,
				onChanged: (callback: (change: IpcFsChanged) => void) => {
					fsChanged.add(callback);
					return () => fsChanged.delete(callback);
				},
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

it("names the bot on this device in the toolbar and leaves file names intact", async () => {
	const cwd = "/fixture/.momo/bots/모모-2";
	const state = useBotsStore.getState().state;
	onTestFinished(() => useBotsStore.setState({ state }));
	const bot = { ...quietBots("/sessions/home.jsonl", true)[0]!, name: "모모", folder: cwd };
	useBotsStore.setState({ state: { ...state, bots: [{ ...bot, device: "peer", name: "Peer" }, bot] } });
	onTestFinished(() => {
		setFocusedSessionRuntime(null);
		useTabsStore.setState({ tabs: [] });
	});
	useTabsStore.setState({ tabs: [{ id: "bot", cwd, status: "ready", kind: "agent", unreadDone: false }] });
	setFocusedSessionRuntime("bot");

	const container = await mount([file("모모-2.txt")]);
	expect(container.querySelector('[title="모모"]')?.textContent).toBe("모모");
	expect(container.querySelector('[data-tree-id="file:모모-2.txt"]')?.textContent).toContain("모모-2.txt");
	expect(useTabsStore.getState().tabs[0]?.cwd).toBe(cwd);
});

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

it("keeps a switch that waits on unsaved edits waiting while the store changes, until the panel goes", async () => {
	await mount([file("a.ts"), file("b.ts")]);
	await act(async () => useUiStore.getState().openFilePreview("a.ts"));
	await act(async () => {
		useUiStore.getState().setFileEditDirty(true);
		useUiStore.getState().openFilesSearch();
	});
	// The store's own changes re-render the viewer: its dialog is up, and only an answer or the viewer's end closes it.
	expect(useUiStore.getState()).toMatchObject({
		filePreviewPath: "a.ts",
		pendingFileSwitch: { filePreviewPath: null },
	});
	await act(async () => useUiStore.getState().keepFileOpen("a.ts"));
	expect(useUiStore.getState()).toMatchObject({ fileEditDirty: true, pendingFileSwitch: { filePreviewPath: null } });

	await act(async () => root?.unmount());
	root = null;
	expect(useUiStore.getState()).toMatchObject({ fileEditDirty: false, pendingFileSwitch: null });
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
		opId: expect.any(String),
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
	const opId = expect.any(String);
	expect(calls).toEqual([
		{ op: "move", items: [{ path: "a.txt", parent: "src" }], opId },
		{ op: "move", items: [{ path: "src/b.ts", parent: "" }], opId },
		{ op: "move", items: [{ path: "src/b.ts", parent: "" }], opId },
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
		expect(calls).toEqual([
			[{ op: "move", items: [{ path: "a.txt", parent: "src" }], opId: expect.any(String) }, "t1"],
		]);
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

/** The props React gave `element` (linkedom fires no React change event for a typed value). */
function reactProps(element: unknown): Record<string, (event: object) => void> {
	const record = element as Record<string, unknown>;
	const key = Object.getOwnPropertyNames(record).find(name => name.startsWith("__reactProps$"));
	return (key ? record[key] : {}) as Record<string, (event: object) => void>;
}

/** A row clicked as a browser does it: the press, then the click, with these keys held. */
async function clickRow(container: HTMLElement, id: string, keys: { metaKey?: boolean; shiftKey?: boolean }) {
	await act(async () => {
		for (const type of ["mousedown", "click"]) {
			const event = new Event(type, { bubbles: true });
			for (const [key, value] of Object.entries(keys)) Object.defineProperty(event, key, { value });
			container.querySelector(`[data-tree-id="${id}"]`)?.dispatchEvent(event);
		}
	});
}

/** The menu item of the open context menu whose text has `text`. */
const menuItem = (text: string) =>
	[...document.querySelectorAll('[role="menuitem"]')].find(item => item.textContent?.includes(text)) ?? null;

/** The confirm dialog's Move to Trash. */
const confirmTrash = () =>
	[...document.querySelectorAll("button")].find(item => item.textContent === "Move to Trash") ?? null;

/** A move's answer as main gives it: each item into its folder, with made-up identities. */
const movedInto = (mutation: IpcFsMutation): IpcFsMutateResult =>
	mutation.op === "move"
		? {
				ok: true,
				moves: mutation.items.map(({ path, parent }) => ({
					path,
					to: `${parent ? `${parent}/` : ""}${path.split("/").at(-1)}`,
					id: `id:${path}`,
					parentId: `parent:${path}`,
				})),
			}
		: { ok: false, error: "unexpected" };

/** Picks `path` alone and moves it into `src` from that folder's menu. */
async function moveIntoSrc(container: HTMLElement, path: string): Promise<void> {
	await clickRow(container, `file:${path}`, { metaKey: true });
	await press(container.querySelector('[data-tree-id="dir:src"]'), "contextmenu");
	await press(menuItem("Move 1 selected here"), "click");
	await act(async () => {});
}

it("ranges a Shift-click over the rows a filter shows, never over one it hides (release review, blocker 1)", async () => {
	const calls: IpcFsMutation[] = [];
	const mutate = async (mutation: IpcFsMutation): Promise<IpcFsMutateResult> => {
		calls.push(mutation);
		return mutation.op === "trash" ? { ok: true, path: mutation.path } : { ok: false, error: "unexpected" };
	};
	const container = await mount([file("a.hit"), file("b.secret"), file("c.hit")], false, mutate);
	await act(async () => {});
	const input = container.querySelector('input[aria-label="Search files"]');
	Object.getOwnPropertyDescriptor(Object.getPrototypeOf(input), "value")?.set?.call(input, ".hit");
	await act(async () => reactProps(input).onChange?.({ target: input, currentTarget: input }));
	expect(container.querySelector('[data-tree-id="file:b.secret"]')).toBeNull();
	await clickRow(container, "file:a.hit", { metaKey: true });
	await clickRow(container, "file:c.hit", { shiftKey: true });
	expect(container.querySelector("[data-files-picked]")?.textContent).toContain("2 selected");
	await press(button(container, "Move 2 to Trash"), "click");
	await press(confirmTrash(), "click");
	await act(async () => {});
	expect(calls).toEqual([
		{ op: "trash", path: "a.hit" },
		{ op: "trash", path: "c.hit" },
	]);
});

it("lets go of a single picked row once it went to the Trash, so a new file with its name is never taken (release review, blocker 3)", async () => {
	const calls: IpcFsMutation[] = [];
	const mutate = async (mutation: IpcFsMutation): Promise<IpcFsMutateResult> => {
		calls.push(mutation);
		return mutation.op === "trash" ? { ok: true, path: mutation.path } : { ok: false, error: "unexpected" };
	};
	// The list still answers A after the trash: a new A was made with its name.
	const container = await mount([file("A"), file("B")], false, mutate);
	await act(async () => {});
	await clickRow(container, "file:A", { metaKey: true });
	expect(container.querySelector("[data-files-picked]")?.textContent).toContain("1 selected");
	await press(button(container, "Move 1 to Trash"), "click");
	await press(confirmTrash(), "click");
	await act(async () => {});
	expect(calls).toEqual([{ op: "trash", path: "A" }]);
	expect(container.querySelector("[data-files-picked]")).toBeNull();
	// B picked next: only B goes.
	await clickRow(container, "file:B", { metaKey: true });
	await press(button(container, "Move 1 to Trash"), "click");
	await press(confirmTrash(), "click");
	await act(async () => {});
	expect(calls).toEqual([
		{ op: "trash", path: "A" },
		{ op: "trash", path: "B" },
	]);
});

it("gives a move made after the panel came back its own toast, whose Undo undoes that move (release review, blocker 4)", async () => {
	const calls: IpcFsMutation[] = [];
	const mutate = async (mutation: IpcFsMutation): Promise<IpcFsMutateResult> => {
		calls.push(mutation);
		return movedInto(mutation);
	};
	const tree: FsTreeEntry[] = [{ kind: "dir", name: "src", path: "src", children: [] }, file("A"), file("B")];
	useToastStore.setState({ toasts: [] });
	try {
		await moveIntoSrc(await mount(tree, false, mutate), "A");
		// Files → Changes → Files: the panel unmounts and mounts again while A's toast still shows.
		await act(async () => root?.unmount());
		root = null;
		await moveIntoSrc(await mount(tree, false, mutate), "B");
		const undos = useToastStore.getState().toasts.filter(item => item.action?.label === "Undo move");
		expect(undos.map(item => item.count)).toEqual([1, 1]);
		await act(async () => undos[1]?.action?.run());
		await act(async () => {});
		expect(calls.at(-1)).toMatchObject({ op: "move", items: [{ path: "src/B", parent: "" }] });
	} finally {
		useToastStore.setState({ toasts: [] });
	}
});

it("asks a host whose answer was lost what became of the move, and keeps its real Undo (release review, blocker 6)", async () => {
	const calls: IpcFsMutation[] = [];
	let moved: IpcFsMutateResult | null = null;
	const mutate = async (mutation: IpcFsMutation): Promise<IpcFsMutateResult> => {
		calls.push(mutation);
		if (mutation.op === "move" && calls.length === 1) {
			// The host moved the file, then the link dropped before its answer came back.
			moved = movedInto(mutation);
			throw new Error("[remote_offline] Host went offline");
		}
		if ((mutation.op as string) === "moveResult")
			return moved ?? { ok: false, code: "operation_unknown", error: "unknown" };
		return movedInto(mutation);
	};
	useToastStore.setState({ toasts: [] });
	try {
		const container = await mount(
			[{ kind: "dir", name: "src", path: "src", children: [] }, file("a.txt")],
			false,
			mutate,
		);
		await act(async () => {});
		await moveIntoSrc(container, "a.txt");
		await act(async () => {});
		const opId = (calls[0] as { opId?: string }).opId;
		expect(opId).toEqual(expect.any(String));
		expect(calls[1]).toEqual({ op: "moveResult", opId });
		expect(button(container, "Undo move")?.hasAttribute("disabled")).toBe(false);
		await press(button(container, "Undo move"), "click");
		await act(async () => {});
		expect(calls[2]).toMatchObject({
			op: "move",
			items: [{ path: "src/a.txt", parent: "", id: "id:a.txt", parentId: "parent:a.txt" }],
		});
	} finally {
		useToastStore.setState({ toasts: [] });
	}
});

it("asks again while the host still runs the move, and never asks after a host's plain refusal (release review, blocker 6)", async () => {
	vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
	const calls: IpcFsMutation[] = [];
	let asked = 0;
	const mutate = async (mutation: IpcFsMutation): Promise<IpcFsMutateResult> => {
		calls.push(mutation);
		if (mutation.op === "move" && mutation.items[0]?.path === "a.txt")
			return {
				ok: false,
				code: "remote_offline",
				error: "fs.mutate timed out",
				uncertain: true,
			} as IpcFsMutateResult;
		if (mutation.op === "move") return { ok: false, code: "exists", error: "taken" };
		if (++asked === 1) return { ok: false, code: "operation_pending", error: "still moving" } as IpcFsMutateResult;
		return { ok: true, moves: [{ path: "a.txt", to: "src/a.txt", id: "1:2", parentId: "1:1" }] } as IpcFsMutateResult;
	};
	try {
		const container = await mount(
			[{ kind: "dir", name: "src", path: "src", children: [] }, file("a.txt"), file("b.txt")],
			false,
			mutate,
		);
		await act(async () => {});
		await moveIntoSrc(container, "a.txt");
		expect(calls.map(call => call.op)).toEqual(["move", "moveResult"]);
		await act(async () => {
			await vi.advanceTimersByTimeAsync(60_000);
		});
		expect(calls.map(call => call.op)).toEqual(["move", "moveResult", "moveResult"]);
		expect(button(container, "Undo move")?.hasAttribute("disabled")).toBe(false);
		// A host that answered "no" is not asked again.
		await moveIntoSrc(container, "b.txt");
		await act(async () => {
			await vi.advanceTimersByTimeAsync(60_000);
		});
		expect(calls.map(call => call.op)).toEqual(["move", "moveResult", "moveResult", "move"]);
	} finally {
		vi.useRealTimers();
	}
});

it("lets go of a clicked folder once it moved, so a new folder with its name never joins the next pick (delta review, B1)", async () => {
	const calls: IpcFsMutation[] = [];
	const mutate = async (mutation: IpcFsMutation): Promise<IpcFsMutateResult> => {
		calls.push(mutation);
		return mutation.op === "trash" ? { ok: true, path: mutation.path } : movedInto(mutation);
	};
	const dir = (path: string): FsTreeEntry => ({ kind: "dir", name: path, path, children: [] });
	// The list still answers A after the move: a new A was made with its name.
	const container = await mount([dir("A"), dir("B"), dir("src")], false, mutate);
	await act(async () => {});
	await clickRow(container, "dir:A", {});
	await press(container.querySelector('[data-tree-id="dir:A"]'), "contextmenu");
	await press(menuItem("Select"), "click");
	await press(container.querySelector('[data-tree-id="dir:src"]'), "contextmenu");
	await press(menuItem("Move 1 selected here"), "click");
	await act(async () => {});
	expect(calls[0]).toMatchObject({ op: "move", items: [{ path: "A", parent: "src" }] });
	await clickRow(container, "dir:B", { metaKey: true });
	expect(container.querySelector("[data-files-picked]")?.textContent).toContain("1 selected");
	await press(button(container, "Move 1 to Trash"), "click");
	await press(confirmTrash(), "click");
	await act(async () => {});
	expect(calls.slice(1)).toEqual([{ op: "trash", path: "B" }]);
});

const dir = (path: string, children: FsTreeEntry[] = []): FsTreeEntry => ({
	kind: "dir",
	name: path.split("/").at(-1) ?? path,
	path,
	children,
});

/** ⌘-clicks `id` and sends what is then picked to the Trash; the count the toolbar showed before. */
async function pickAndTrash(container: HTMLElement, id: string): Promise<string | null | undefined> {
	await clickRow(container, id, { metaKey: true });
	const shown = container.querySelector("[data-files-picked]")?.textContent;
	await press(container.querySelector('button[aria-label^="Move "][aria-label$=" to Trash"]'), "click");
	await press(confirmTrash(), "click");
	await act(async () => {});
	return shown;
}

/** Renames the row `id` to `name` through its menu's name field. */
async function renameRow(container: HTMLElement, id: string, name: string): Promise<void> {
	// The name field focuses itself on the next frame, which linkedom has no clock for.
	vi.stubGlobal("requestAnimationFrame", () => 0);
	vi.stubGlobal("cancelAnimationFrame", () => {});
	onTestFinished(() => {
		vi.unstubAllGlobals();
	});
	await press(container.querySelector(`[data-tree-id="${id}"]`), "contextmenu");
	await press(menuItem("Rename"), "click");
	const input = container.querySelector("[data-files-name-field]");
	expect(input).not.toBeNull();
	Object.getOwnPropertyDescriptor(Object.getPrototypeOf(input), "value")?.set?.call(input, name);
	await act(async () => {
		reactProps(input).onFocus?.({});
		reactProps(input).onBlur?.({});
	});
	await act(async () => {});
}

/** A folder as main lists it after the rename of A to kept and a new A made with A's name: `[A, B, kept]`. */
function renameHost(before: FsTreeEntry[], kept: FsTreeEntry) {
	const calls: IpcFsMutation[] = [];
	let listed = before;
	const mutate = async (mutation: IpcFsMutation): Promise<IpcFsMutateResult> => {
		calls.push(mutation);
		if (mutation.op === "rename") {
			listed = [...before, kept];
			return { ok: true, path: mutation.name };
		}
		return mutation.op === "trash" ? { ok: true, path: mutation.path } : { ok: false, error: "unexpected" };
	};
	return { calls, mutate, list: () => listed };
}

it("never lets a renamed file seed the next pick, so the renamed one is never taken (delta review 2, blocker 3)", async () => {
	const host = renameHost([file("A"), file("B")], file("kept"));
	const container = await mount(host.list, false, host.mutate);
	await act(async () => {});
	await clickRow(container, "file:A", { metaKey: true });
	await renameRow(container, "file:A", "kept");
	expect(host.calls).toEqual([{ op: "rename", path: "A", name: "kept" }]);
	await press(button(container, "Refresh file tree"), "click");
	expect(container.querySelector('[data-tree-id="file:kept"]')).not.toBeNull();
	expect(await pickAndTrash(container, "file:B")).toContain("1 selected");
	expect(host.calls.slice(1)).toEqual([{ op: "trash", path: "B" }]);
});

it("never lets a renamed folder seed the next pick after a row inside it was picked (delta review 2, blocker 3)", async () => {
	const host = renameHost([dir("A", [file("A/sub")]), dir("B")], dir("kept", [file("kept/sub")]));
	const container = await mount(host.list, false, host.mutate);
	await act(async () => {});
	await clickRow(container, "dir:A", {});
	await clickRow(container, "file:A/sub", { metaKey: true });
	await renameRow(container, "dir:A", "kept");
	expect(host.calls).toEqual([{ op: "rename", path: "A", name: "kept" }]);
	await press(button(container, "Refresh file tree"), "click");
	expect(container.querySelector('[data-tree-id="dir:kept"]')).not.toBeNull();
	expect(await pickAndTrash(container, "dir:B")).toContain("1 selected");
	expect(host.calls.slice(1)).toEqual([{ op: "trash", path: "B" }]);
});

it("lets go of a row clicked while its move was still on the way, once the move lands (delta review 2, blocker 2)", async () => {
	const calls: IpcFsMutation[] = [];
	const answers: Array<() => void> = [];
	let listed: FsTreeEntry[] = [dir("A"), dir("B"), dir("src")];
	const mutate = (mutation: IpcFsMutation): Promise<IpcFsMutateResult> => {
		calls.push(mutation);
		if (mutation.op === "trash") return Promise.resolve({ ok: true, path: mutation.path });
		const { promise, resolve } = Promise.withResolvers<IpcFsMutateResult>();
		answers.push(() => resolve(movedInto(mutation)));
		return promise;
	};
	useToastStore.setState({ toasts: [] });
	onTestFinished(() => useToastStore.setState({ toasts: [] }));
	const container = await mount(() => listed, false, mutate);
	await act(async () => {});
	await clickRow(container, "dir:A", { metaKey: true });
	await press(container.querySelector('[data-tree-id="dir:src"]'), "contextmenu");
	await press(menuItem("Move 1 selected here"), "click");
	expect(calls).toMatchObject([{ op: "move", items: [{ path: "A", parent: "src" }] }]);
	// A still shows while the host moves it, and is clicked.
	await clickRow(container, "dir:A", {});
	expect(container.querySelector('[data-tree-id="dir:A"]')?.getAttribute("aria-selected")).toBe("true");
	// The move lands; then a new A is made with its name.
	listed = [dir("A"), dir("B"), dir("src", [dir("src/A")])];
	await act(async () => answers[0]?.());
	await act(async () => {});
	await press(button(container, "Refresh file tree"), "click");
	expect(container.querySelector('[data-tree-id="dir:A"]')).not.toBeNull();
	expect(await pickAndTrash(container, "dir:B")).toContain("1 selected");
	expect(calls.slice(1)).toEqual([{ op: "trash", path: "B" }]);
});

it("lets the panel that came back go of a row a toast's Undo moved away (delta review 2, blocker 1)", async () => {
	const calls: IpcFsMutation[] = [];
	let listed: FsTreeEntry[] = [dir("src"), dir("A"), dir("B")];
	const mutate = async (mutation: IpcFsMutation): Promise<IpcFsMutateResult> => {
		calls.push(mutation);
		if (mutation.op === "trash") return { ok: true, path: mutation.path };
		if (mutation.op === "move")
			listed =
				mutation.items[0]?.parent === "src"
					? [dir("src", [dir("src/A")]), dir("B")]
					: [dir("src"), dir("A"), dir("B")];
		return movedInto(mutation);
	};
	useToastStore.setState({ toasts: [] });
	onTestFinished(() => useToastStore.setState({ toasts: [] }));
	const first = await mount(() => listed, false, mutate);
	await act(async () => {});
	await clickRow(first, "dir:A", { metaKey: true });
	await press(first.querySelector('[data-tree-id="dir:src"]'), "contextmenu");
	await press(menuItem("Move 1 selected here"), "click");
	await act(async () => {});
	expect(calls).toMatchObject([{ op: "move", items: [{ path: "A", parent: "src" }] }]);
	// Files → Changes → Files: the panel unmounts and mounts again while the move's toast still shows.
	await act(async () => root?.unmount());
	root = null;
	const container = await mount(() => listed, false, mutate);
	await act(async () => {});
	await clickRow(container, "dir:src", {});
	await clickRow(container, "dir:src/A", {});
	expect(container.querySelector('[data-tree-id="dir:src/A"]')?.getAttribute("aria-selected")).toBe("true");
	const undo = useToastStore.getState().toasts.find(item => item.action?.label === "Undo move");
	await act(async () => undo?.action?.run());
	await act(async () => {});
	expect(calls[1]).toMatchObject({ op: "move", items: [{ path: "src/A", parent: "" }] });
	// A new src/A is made with the name, and the tree is read again.
	listed = [dir("src", [dir("src/A")]), dir("A"), dir("B")];
	await press(button(container, "Refresh file tree"), "click");
	expect(container.querySelector('[data-tree-id="dir:src/A"]')).not.toBeNull();
	expect(await pickAndTrash(container, "dir:B")).toContain("1 selected");
	expect(calls.slice(2)).toEqual([{ op: "trash", path: "B" }]);
});

/** `entry` as main lists it, with the identity of the one entry at its path now. */
const known = (entry: FsTreeEntry, id: string): FsTreeEntry => ({ ...entry, id });

it("never carries a row's selection over to a new entry another window made at its path (delta review 3, blocker 1)", async () => {
	const calls: IpcFsMutation[] = [];
	const mutate = async (mutation: IpcFsMutation): Promise<IpcFsMutateResult> => {
		calls.push(mutation);
		return mutation.op === "trash" ? { ok: true, path: mutation.path } : { ok: false, error: "unexpected" };
	};
	// This window shows src/A, which another window moved there.
	let listed: FsTreeEntry[] = [known(dir("src", [known(dir("src/A"), "a-1")]), "src"), known(dir("B"), "b")];
	const container = await mount(() => listed, false, mutate);
	await act(async () => {});
	await clickRow(container, "dir:src", {});
	await clickRow(container, "dir:src/A", {});
	expect(container.querySelector('[data-tree-id="dir:src/A"]')?.getAttribute("aria-selected")).toBe("true");
	// The other window's Undo moves it back and a new src/A is made with the name; this window is never told.
	listed = [known(dir("src", [known(dir("src/A"), "a-2")]), "src"), known(dir("A"), "a-1"), known(dir("B"), "b")];
	await press(button(container, "Refresh file tree"), "click");
	expect(container.querySelector('[data-tree-id="dir:src/A"]')).not.toBeNull();
	expect(await pickAndTrash(container, "dir:B")).toContain("1 selected");
	expect(calls).toEqual([{ op: "trash", path: "B" }]);
});

it("lets go of what another window's write took away and reads the tree again (delta review 3, blocker 1)", async () => {
	const calls: IpcFsMutation[] = [];
	const mutate = async (mutation: IpcFsMutation): Promise<IpcFsMutateResult> => {
		calls.push(mutation);
		return mutation.op === "trash" ? { ok: true, path: mutation.path } : { ok: false, error: "unexpected" };
	};
	// A host that gives no identities: the other window's word is what tells this one.
	let listed: FsTreeEntry[] = [dir("src", [dir("src/A")]), dir("B")];
	const container = await mount(() => listed, false, mutate);
	await act(async () => {});
	await clickRow(container, "dir:src", {});
	await clickRow(container, "dir:src/A", {});
	listed = [dir("src"), dir("A"), dir("B")];
	await act(async () => {
		for (const listener of fsChanged) listener({ cwd: "", gone: ["src/A"], origin: "other-window" });
	});
	await act(async () => {});
	expect(container.querySelector('[data-tree-id="dir:src/A"]')).toBeNull();
	listed = [dir("src", [dir("src/A")]), dir("A"), dir("B")];
	await press(button(container, "Refresh file tree"), "click");
	expect(container.querySelector('[data-tree-id="dir:src/A"]')).not.toBeNull();
	expect(await pickAndTrash(container, "dir:B")).toContain("1 selected");
	expect(calls).toEqual([{ op: "trash", path: "B" }]);
});

it("drops a row a toast's Undo moved away from the panel that came back at once, never left to click (delta review 3, blocker 2)", async () => {
	const calls: IpcFsMutation[] = [];
	let listed: FsTreeEntry[] = [dir("src"), dir("A"), dir("B")];
	const mutate = async (mutation: IpcFsMutation): Promise<IpcFsMutateResult> => {
		calls.push(mutation);
		if (mutation.op === "trash") return { ok: true, path: mutation.path };
		if (mutation.op === "move")
			listed =
				mutation.items[0]?.parent === "src"
					? [dir("src", [dir("src/A")]), dir("B")]
					: [dir("src"), dir("A"), dir("B")];
		return movedInto(mutation);
	};
	useToastStore.setState({ toasts: [] });
	onTestFinished(() => useToastStore.setState({ toasts: [] }));
	const first = await mount(() => listed, false, mutate);
	await act(async () => {});
	await clickRow(first, "dir:A", { metaKey: true });
	await press(first.querySelector('[data-tree-id="dir:src"]'), "contextmenu");
	await press(menuItem("Move 1 selected here"), "click");
	await act(async () => {});
	expect(calls).toMatchObject([{ op: "move", items: [{ path: "A", parent: "src" }] }]);
	// Files → Changes → Files, and src is opened in the panel that came back.
	await act(async () => root?.unmount());
	root = null;
	const container = await mount(() => listed, false, mutate);
	await act(async () => {});
	await clickRow(container, "dir:src", {});
	await clickRow(container, "dir:src/A", {});
	expect(container.querySelector('[data-tree-id="dir:src/A"]')?.getAttribute("aria-selected")).toBe("true");
	const undo = useToastStore.getState().toasts.find(item => item.action?.label === "Undo move");
	await act(async () => undo?.action?.run());
	await act(async () => {});
	expect(calls[1]).toMatchObject({ op: "move", items: [{ path: "src/A", parent: "" }] });
	// No Refresh: src/A left, so its row is gone and cannot be clicked.
	expect(container.querySelector('[data-tree-id="dir:src/A"]')).toBeNull();
	expect(container.querySelector('[data-tree-id="dir:A"]')).not.toBeNull();
	await clickRow(container, "dir:src/A", {});
	listed = [dir("src", [dir("src/A")]), dir("A"), dir("B")];
	await press(button(container, "Refresh file tree"), "click");
	expect(container.querySelector('[data-tree-id="dir:src/A"]')).not.toBeNull();
	expect(await pickAndTrash(container, "dir:B")).toContain("1 selected");
	expect(calls.slice(2)).toEqual([{ op: "trash", path: "B" }]);
});

/** A dialog is open (a closing one stays in the page for its exit, as a presentation). */
const dialogOpen = () => document.querySelector('[role="dialog"]') !== null;

/** Opens `src` and src/A's Move to Trash confirm from its menu, which then stays open. */
async function openTrashForSrcA(container: HTMLElement): Promise<void> {
	await clickRow(container, "dir:src", {});
	await press(container.querySelector('[data-tree-id="dir:src/A"]'), "contextmenu");
	await press(menuItem("Move to Trash"), "click");
	expect(dialogOpen()).toBe(true);
}

it("never trashes a new entry made at a path its open Trash confirm named after another window's Undo (delta review 4, blocker 1)", async () => {
	const calls: IpcFsMutation[] = [];
	const mutate = async (mutation: IpcFsMutation): Promise<IpcFsMutateResult> => {
		calls.push(mutation);
		return mutation.op === "trash" ? { ok: true, path: mutation.path } : { ok: false, error: "unexpected" };
	};
	let listed: FsTreeEntry[] = [known(dir("src", [known(dir("src/A"), "a-1")]), "src"), known(dir("B"), "b")];
	const container = await mount(() => listed, false, mutate);
	await act(async () => {});
	await openTrashForSrcA(container);
	// Window 1's Undo moves src/A back out, then makes a new src/A with its name.
	listed = [known(dir("src"), "src"), known(dir("A"), "a-1"), known(dir("B"), "b")];
	await act(async () => {
		for (const listener of fsChanged) listener({ cwd: "", gone: ["src/A"], origin: "other-window" });
	});
	await act(async () => {});
	listed = [known(dir("src", [known(dir("src/A"), "a-2")]), "src"), known(dir("A"), "a-1"), known(dir("B"), "b")];
	await act(async () => {
		for (const listener of fsChanged) listener({ cwd: "", gone: [], origin: "other-window" });
	});
	await act(async () => {});
	expect(container.querySelector('[data-tree-id="dir:src/A"]')).not.toBeNull();
	// The confirm closed on its own; a press on its button on the way out never takes the new src/A.
	expect(dialogOpen()).toBe(false);
	await press(confirmTrash(), "click");
	await act(async () => {});
	expect(calls).toEqual([]);
});

it("closes an open Trash confirm whose entry another app replaced at its path, and trashes nothing (delta review 4, blocker 1)", async () => {
	const calls: IpcFsMutation[] = [];
	const mutate = async (mutation: IpcFsMutation): Promise<IpcFsMutateResult> => {
		calls.push(mutation);
		return mutation.op === "trash" ? { ok: true, path: mutation.path } : { ok: false, error: "unexpected" };
	};
	let listed: FsTreeEntry[] = [known(dir("src", [known(dir("src/A"), "a-1")]), "src"), known(dir("B"), "b")];
	const container = await mount(() => listed, false, mutate);
	await act(async () => {});
	await openTrashForSrcA(container);
	// No word of it reaches this window; the next read finds another entry at src/A.
	listed = [known(dir("src", [known(dir("src/A"), "a-2")]), "src"), known(dir("B"), "b")];
	await press(button(container, "Refresh file tree"), "click");
	await act(async () => {});
	expect(dialogOpen()).toBe(false);
	await press(confirmTrash(), "click");
	await act(async () => {});
	expect(calls).toEqual([]);
});

/** A host that answers only Trash, and the writes it was sent with the tab each went to. */
function trashHost() {
	const calls: Array<[IpcFsMutation, string | undefined]> = [];
	const mutate = async (mutation: IpcFsMutation, tabId?: string): Promise<IpcFsMutateResult> => {
		calls.push([mutation, tabId]);
		return mutation.op === "trash" ? { ok: true, path: mutation.path } : { ok: false, error: "unexpected" };
	};
	return { calls, mutate };
}

/** Presses the open row menu's Move to Trash, if there is one, and then the confirm's, if one opened. */
async function trashFromMenu(): Promise<void> {
	await press(menuItem("Move to Trash"), "click");
	await press(confirmTrash(), "click");
	await act(async () => {});
}

it("closes src/A's open row menu once another window's Undo replaced it, and trashes nothing (delta review 5, blocker 1)", async () => {
	const host = trashHost();
	let listed: FsTreeEntry[] = [known(dir("src", [known(dir("src/A"), "a-1")]), "src"), known(dir("B"), "b")];
	const container = await mount(() => listed, false, host.mutate);
	await act(async () => {});
	await clickRow(container, "dir:src", {});
	await press(container.querySelector('[data-tree-id="dir:src/A"]'), "contextmenu");
	expect(menuItem("Move to Trash")).not.toBeNull();
	// Window 1's Undo moves src/A back out, then makes a new src/A with its name.
	listed = [known(dir("src"), "src"), known(dir("A"), "a-1"), known(dir("B"), "b")];
	await act(async () => {
		for (const listener of fsChanged) listener({ cwd: "", gone: ["src/A"], origin: "other-window" });
	});
	await act(async () => {});
	listed = [known(dir("src", [known(dir("src/A"), "a-2")]), "src"), known(dir("A"), "a-1"), known(dir("B"), "b")];
	await act(async () => {
		for (const listener of fsChanged) listener({ cwd: "", gone: [], origin: "other-window" });
	});
	await act(async () => {});
	expect(container.querySelector('[data-tree-id="dir:src/A"]')).not.toBeNull();
	expect(menuItem("Move to Trash")).toBeNull();
	await trashFromMenu();
	expect(host.calls).toEqual([]);
});

it("closes a row menu whose entry the next read finds replaced at its path, and trashes nothing (delta review 5, blocker 1)", async () => {
	const host = trashHost();
	let listed: FsTreeEntry[] = [known(dir("src", [known(dir("src/A"), "a-1")]), "src"), known(dir("B"), "b")];
	const container = await mount(() => listed, false, host.mutate);
	await act(async () => {});
	await clickRow(container, "dir:src", {});
	await press(container.querySelector('[data-tree-id="dir:src/A"]'), "contextmenu");
	// No word of it reaches this window; the next read finds another entry at src/A.
	listed = [known(dir("src", [known(dir("src/A"), "a-2")]), "src"), known(dir("B"), "b")];
	await act(async () => {
		for (const listener of fsChanged) listener({ cwd: "", gone: [], origin: "other-window" });
	});
	await act(async () => {});
	expect(menuItem("Move to Trash")).toBeNull();
	await trashFromMenu();
	expect(host.calls).toEqual([]);
});

it("closes a row menu when the panel switches to another tab's folder, and trashes nothing there (delta review 5, blocker 1)", async () => {
	const host = trashHost();
	useTabsStore.setState({
		tabs: [
			{ id: "t1", cwd: "/wt-1" },
			{ id: "t2", cwd: "/wt-2" },
		] as never,
	});
	setFocusedSessionRuntime("t1");
	try {
		// Both worktrees hold src/A.
		const container = await mount(() => [dir("src", [dir("src/A")]), dir("B")], false, host.mutate);
		await act(async () => {});
		await clickRow(container, "dir:src", {});
		await press(container.querySelector('[data-tree-id="dir:src/A"]'), "contextmenu");
		expect(menuItem("Move to Trash")).not.toBeNull();
		await act(async () => {
			setFocusedSessionRuntime("t2");
			useTabsStore.setState({
				tabs: [
					{ id: "t1", cwd: "/wt-1/" },
					{ id: "t2", cwd: "/wt-2" },
				] as never,
			});
		});
		await act(async () => {});
		expect(container.querySelector("[data-files-tree]")?.closest(".omp-explorer")?.textContent).toContain("wt-2");
		expect(menuItem("Move to Trash")).toBeNull();
		await trashFromMenu();
		expect(host.calls).toEqual([]);
	} finally {
		setFocusedSessionRuntime(null);
		useTabsStore.setState({ tabs: [] });
	}
});

it("closes a rename field whose row another window took away or replaced at its path (delta review 5, blocker 1)", async () => {
	vi.stubGlobal("requestAnimationFrame", () => 0);
	vi.stubGlobal("cancelAnimationFrame", () => {});
	onTestFinished(() => {
		vi.unstubAllGlobals();
	});
	const host = trashHost();
	let listed: FsTreeEntry[] = [known(dir("src", [known(dir("src/A"), "a-1")]), "src"), known(dir("B"), "b")];
	const container = await mount(() => listed, false, host.mutate);
	await act(async () => {});
	await clickRow(container, "dir:src", {});
	const renameSrcA = async () => {
		await press(container.querySelector('[data-tree-id="dir:src/A"]'), "contextmenu");
		await press(menuItem("Rename"), "click");
		expect(container.querySelector("[data-files-name-field]")).not.toBeNull();
	};
	// Replaced at its path, read without a word.
	await renameSrcA();
	listed = [known(dir("src", [known(dir("src/A"), "a-2")]), "src"), known(dir("B"), "b")];
	await press(button(container, "Refresh file tree"), "click");
	await act(async () => {});
	expect(container.querySelector('[data-tree-id="dir:src/A"]')).not.toBeNull();
	expect(container.querySelector("[data-files-name-field]")).toBeNull();
	// Taken away by another window's write, which says so.
	await renameSrcA();
	listed = [known(dir("src"), "src"), known(dir("A"), "a-2"), known(dir("B"), "b")];
	await act(async () => {
		for (const listener of fsChanged) listener({ cwd: "", gone: ["src/A"], origin: "other-window" });
	});
	await act(async () => {});
	listed = [known(dir("src", [known(dir("src/A"), "a-3")]), "src"), known(dir("A"), "a-2"), known(dir("B"), "b")];
	await press(button(container, "Refresh file tree"), "click");
	await act(async () => {});
	expect(container.querySelector('[data-tree-id="dir:src/A"]')).not.toBeNull();
	expect(container.querySelector("[data-files-name-field]")).toBeNull();
	expect(host.calls).toEqual([]);
});
