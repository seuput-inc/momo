/**
 * F02: picking several tree rows, moving them into a folder and undoing exactly what moved. The disk is an
 * in-memory project answering `fs.mutate` `move` as the core does: each item on its own, `exists` for a taken name,
 * never replacing anything. Selection modes follow Orca's useFileExplorerKeys.test.ts (stablyai/orca, MIT;
 * THIRD_PARTY_NOTICES.txt).
 */
import { expect, it } from "vitest";
import type { IpcFsMutateResult, IpcFsMutation } from "../../../shared/ipc-types";
import {
	MAX_UNDO_STEPS,
	MoveHistory,
	moveItems,
	moveOutcome,
	NO_SELECTION,
	selectionMode,
	updateSelection,
} from "./files-selection";

/** Files by path (folders are implied by their files, plus `dirs`). */
function fakeProject(files: Record<string, string>, dirs: string[] = []) {
	const disk = {
		files: new Map(Object.entries(files)),
		dirs: new Set(dirs),
		calls: 0,
		failNext: null as string | null,
	};
	const exists = (path: string) =>
		disk.files.has(path) || disk.dirs.has(path) || [...disk.files.keys()].some(file => file.startsWith(`${path}/`));
	const mutate = async (mutation: IpcFsMutation): Promise<IpcFsMutateResult> => {
		disk.calls++;
		if (mutation.op !== "move") throw new Error("only moves here");
		return {
			ok: true,
			moves: mutation.items.map(({ path, parent }) => {
				const name = path.slice(path.lastIndexOf("/") + 1);
				const to = parent ? `${parent}/${name}` : name;
				if (disk.failNext === path) {
					disk.failNext = null;
					return { path, error: "EACCES: permission denied" };
				}
				if (!exists(path)) return { path, code: "file_not_found", error: "File not found" } as const;
				if (to === path) return { path, to };
				if (exists(to)) return { path, code: "exists", error: "A file with that name already exists" } as const;
				for (const [file, text] of [...disk.files]) {
					if (file === path || file.startsWith(`${path}/`)) {
						disk.files.delete(file);
						disk.files.set(to + file.slice(path.length), text);
					}
				}
				if (disk.dirs.delete(path)) disk.dirs.add(to);
				return { path, to };
			}),
		};
	};
	return { disk, mutate, snapshot: () => [...disk.files].sort(([a], [b]) => a.localeCompare(b)) };
}

it("picks rows by click, ⌘/Ctrl-click and Shift-click in tree order", () => {
	const rows = ["dir:src", "file:src/a.ts", "file:src/b.ts", "file:README.md"];
	expect(selectionMode({ metaKey: true }, true)).toBe("toggle");
	expect(selectionMode({ ctrlKey: true }, true)).toBe("replace");
	expect(selectionMode({ ctrlKey: true }, false)).toBe("toggle");
	expect(selectionMode({ shiftKey: true, metaKey: true }, true)).toBe("additiveRange");
	let selection = updateSelection(NO_SELECTION, rows, "file:src/a.ts", "replace");
	selection = updateSelection(selection, rows, "file:README.md", "range");
	expect([...selection.picked]).toEqual(["file:src/a.ts", "file:src/b.ts", "file:README.md"]);
	selection = updateSelection(selection, rows, "file:src/b.ts", "toggle");
	expect([...selection.picked]).toEqual(["file:src/a.ts", "file:README.md"]);
	selection = updateSelection(selection, rows, "dir:src", "additiveRange");
	expect(new Set(selection.picked)).toEqual(new Set(["file:src/a.ts", "file:README.md", "dir:src"]));
	expect(updateSelection(selection, rows, "file:src/b.ts", "replace").picked).toEqual(new Set(["file:src/b.ts"]));
});

it("leaves out what is already in the folder, the folder itself and what moves with a picked folder", () => {
	expect(
		moveItems(["dir:src", "file:src/a.ts", "file:docs/x.md", "file:README.md", "dir:docs", "dir:docs/deep"], "docs"),
	).toEqual([
		{ path: "src", parent: "docs" },
		{ path: "README.md", parent: "docs" },
	]);
	expect(moveItems(["dir:docs"], "docs/deep")).toEqual([]);
	expect(moveItems(["file:src/a.ts"], "")).toEqual([{ path: "src/a.ts", parent: "" }]);
});

it("moves a selection past a name collision and a failure in the middle, then undo restores the original tree", async () => {
	const project = fakeProject(
		{
			"a.txt": "A",
			"b.txt": "B",
			"c.txt": "C",
			"src/d.ts": "D",
			"src/nested/e.ts": "E",
			"dest/b.txt": "dest B",
		},
		["dest"],
	);
	const before = project.snapshot();
	const history = new MoveHistory();
	project.disk.failNext = "c.txt";
	const result = await project.mutate({
		op: "move",
		items: moveItems(["file:a.txt", "file:b.txt", "file:c.txt", "dir:src", "file:src/d.ts"], "dest"),
	});
	const { moved, failed } = moveOutcome(result);
	expect(moved).toEqual([
		{ from: "a.txt", to: "dest/a.txt" },
		{ from: "src", to: "dest/src" },
	]);
	expect(failed.map(item => [item.path, item.code])).toEqual([
		["b.txt", "exists"],
		["c.txt", undefined],
	]);
	history.record(moved);
	expect(project.disk.files.get("dest/b.txt")).toBe("dest B");
	expect(project.disk.files.get("dest/src/nested/e.ts")).toBe("E");

	const undone = await history.undo(project.mutate);
	expect(undone?.restored.map(item => item.to)).toEqual(["a.txt", "src"]);
	expect(undone?.failed).toEqual([]);
	expect(history.size).toBe(0);
	expect(project.snapshot()).toEqual(before);
	expect(project.disk.files.size).toBe(before.length);
	expect(await history.undo(project.mutate)).toBeNull();
});

it("keeps on the history what could not go back, and a step whose answer never came (a paired host's dropped link)", async () => {
	const project = fakeProject({ "a.txt": "A", "b.txt": "B" }, ["dest"]);
	const history = new MoveHistory();
	const { moved } = moveOutcome(
		await project.mutate({ op: "move", items: moveItems(["file:a.txt", "file:b.txt"], "dest") }),
	);
	history.record(moved);
	// Someone made a new a.txt where the moved one came from.
	project.disk.files.set("a.txt", "new A");
	const partial = await history.undo(project.mutate);
	expect(partial?.restored).toEqual([{ from: "dest/b.txt", to: "b.txt" }]);
	expect(partial?.failed.map(item => [item.path, item.code])).toEqual([["dest/a.txt", "exists"]]);
	expect(history.size).toBe(1);
	expect(project.disk.files.get("a.txt")).toBe("new A");
	expect(project.disk.files.get("dest/a.txt")).toBe("A");

	const linkDown = async (): Promise<IpcFsMutateResult> => {
		throw new Error("The paired computer is unreachable");
	};
	await expect(history.undo(linkDown)).rejects.toThrow("unreachable");
	expect(history.size).toBe(1);
	project.disk.files.delete("a.txt");
	expect((await history.undo(project.mutate))?.restored).toEqual([{ from: "dest/a.txt", to: "a.txt" }]);
	expect(project.disk.files.get("a.txt")).toBe("A");
});

it("records nothing for a move where nothing moved and keeps the newest steps only", () => {
	const history = new MoveHistory();
	history.record([]);
	expect(history.size).toBe(0);
	for (let step = 0; step < MAX_UNDO_STEPS + 5; step++) history.record([{ from: `f${step}`, to: `d/f${step}` }]);
	expect(history.size).toBe(MAX_UNDO_STEPS);
	expect(moveOutcome({ ok: true, moves: [{ path: "a", to: "a" }] }).moved).toEqual([]);
});

it("names each moved entry's identity on undo, so another entry at that path is refused, not taken (F02)", async () => {
	const sent: IpcFsMutation[] = [];
	const history = new MoveHistory();
	const { moved } = moveOutcome({
		ok: true,
		moves: [
			{ path: "a.txt", to: "dest/a.txt", id: "16777220:9" },
			{ path: "b.txt", to: "dest/b.txt", id: "16777220:10" },
		],
	});
	history.record(moved);
	const undone = await history.undo(async mutation => {
		sent.push(mutation);
		// The core: a.txt was swapped for another file since; b.txt is the one that moved.
		return {
			ok: true,
			moves: [
				{ path: "dest/a.txt", code: "entry_changed", error: "Another entry is at this place now" },
				{ path: "dest/b.txt", to: "b.txt", id: "16777220:10" },
			],
		};
	});
	expect(sent).toEqual([
		{
			op: "move",
			items: [
				{ path: "dest/a.txt", parent: "", id: "16777220:9" },
				{ path: "dest/b.txt", parent: "", id: "16777220:10" },
			],
		},
	]);
	expect(undone?.failed.map(item => item.code)).toEqual(["entry_changed"]);
	expect(history.size).toBe(1);
});

it("undoes the step a toast was shown for, not a later one (the review of 1 Dec 2026, defect 14)", async () => {
	const project = fakeProject({ "a.txt": "A", "b.txt": "B" }, ["one", "two"]);
	const history = new MoveHistory();
	const first = history.record(
		moveOutcome(await project.mutate({ op: "move", items: moveItems(["file:a.txt"], "one") })).moved,
	);
	history.record(moveOutcome(await project.mutate({ op: "move", items: moveItems(["file:b.txt"], "two") })).moved);
	expect(first).not.toBeNull();
	// The first move's toast, pressed after the second move: only a.txt goes back, b.txt's step stays on the history.
	const undone = await history.undo(project.mutate, first ?? undefined);
	expect(undone?.restored).toEqual([{ from: "one/a.txt", to: "a.txt" }]);
	expect(project.disk.files.get("a.txt")).toBe("A");
	expect(project.disk.files.get("two/b.txt")).toBe("B");
	expect(history.size).toBe(1);
	// Pressed again (or after the step left the history): nothing moves.
	expect(await history.undo(project.mutate, first ?? undefined)).toBeNull();
	expect(project.disk.files.get("two/b.txt")).toBe("B");
});

it("names the folder each entry left on undo, so it never lands in another folder of that name (release review, blocker 5)", async () => {
	const sent: IpcFsMutation[] = [];
	const history = new MoveHistory();
	const { moved } = moveOutcome({
		ok: true,
		moves: [{ path: "original/a", to: "dest/a", id: "16777220:9", parentId: "16777220:4" }],
	});
	history.record(moved);
	const undone = await history.undo(async mutation => {
		sent.push(mutation);
		return {
			ok: true,
			moves: [{ path: "dest/a", code: "folder_changed", error: "The folder it came from is another folder now" }],
		};
	});
	expect(sent).toEqual([
		{ op: "move", items: [{ path: "dest/a", parent: "original", id: "16777220:9", parentId: "16777220:4" }] },
	]);
	expect(undone?.failed.map(item => item.code)).toEqual(["folder_changed"]);
	// It stays on the history: once the folder is back, the undo can run again.
	expect(history.size).toBe(1);
});
