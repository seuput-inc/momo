/**
 * F01: the Files viewer's Edit autosaves through the one conditional save, and neither the disk nor the draft is
 * lost when writes race: an outside write just before the save, typing while the save is in flight, a paired host's
 * failed write. A fake disk holds one file and answers `fs.mutate` `write` as the core does (`changed_on_disk` when
 * the time differs, unless forced). The races follow Orca's editor-autosave-conflict-flow.test.ts (stablyai/orca,
 * MIT; THIRD_PARTY_NOTICES.txt).
 */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { IpcFsMutateResult } from "../../../../shared/ipc-types";
import { AUTOSAVE_DELAY_MS, FileEditorSaves } from "./file-editor-saves";

interface Write {
	content: string;
	expectedMtimeMs: number;
	force: boolean;
}

/** One file on a disk whose clock moves with every write. */
function fakeDisk(initial: string) {
	const disk = { content: initial, mtimeMs: 1000, writes: [] as Write[], linkDown: false, hold: false };
	const held: Array<() => void> = [];
	const apply = (write: Write): IpcFsMutateResult => {
		if (!write.force && write.expectedMtimeMs !== disk.mtimeMs)
			return { ok: false, code: "changed_on_disk", error: "The file changed on disk since it was opened" };
		disk.content = write.content;
		disk.mtimeMs += 10;
		return { ok: true, path: "notes.md", mtimeMs: disk.mtimeMs };
	};
	return {
		disk,
		/** Someone else writes the file. */
		outside(content: string) {
			disk.content = content;
			disk.mtimeMs += 7;
		},
		/** Let the writes held by `disk.hold` reach the disk, in order. */
		release() {
			disk.hold = false;
			for (const run of held.splice(0)) run();
		},
		deps(failed: unknown[] = [], saved: Array<[number, number]> = []) {
			return {
				stat: async () => ({ ok: true, mtimeMs: disk.mtimeMs, size: disk.content.length }),
				read: async () => ({
					ok: true,
					content: disk.content,
					truncated: false,
					binary: false,
					size: disk.content.length,
				}),
				write: (content: string, expectedMtimeMs: number, force: boolean): Promise<IpcFsMutateResult> => {
					const write = { content, expectedMtimeMs, force };
					disk.writes.push(write);
					if (disk.linkDown) return Promise.reject(new Error("The paired computer is unreachable"));
					if (!disk.hold) return Promise.resolve(apply(write));
					const { promise, resolve } = Promise.withResolvers<IpcFsMutateResult>();
					held.push(() => resolve(apply(write)));
					return promise;
				},
				changed: () => {},
				saved: (mtimeMs: number, size: number) => saved.push([mtimeMs, size]),
				failed: (cause: unknown) => failed.push(cause),
			};
		},
	};
}

async function idle(): Promise<void> {
	await vi.advanceTimersByTimeAsync(AUTOSAVE_DELAY_MS + 1);
}

let editors: FileEditorSaves[] = [];
async function open(deps: ReturnType<ReturnType<typeof fakeDisk>["deps"]>): Promise<FileEditorSaves> {
	const editor = new FileEditorSaves(deps);
	editors.push(editor);
	await editor.load();
	return editor;
}

beforeEach(() => {
	vi.useFakeTimers();
});
afterEach(() => {
	for (const editor of editors) editor.dispose();
	editors = [];
	vi.useRealTimers();
});

it("autosaves the draft after a pause and a reopened editor reads it back", async () => {
	const file = fakeDisk("# Notes\n");
	const saved: Array<[number, number]> = [];
	const editor = await open(file.deps([], saved));
	editor.edit("# Notes\nfirst");
	editor.edit("# Notes\nfirst line\n");
	expect(editor.dirty).toBe(true);
	await vi.advanceTimersByTimeAsync(AUTOSAVE_DELAY_MS - 1);
	expect(file.disk.writes).toHaveLength(0);
	await idle();
	expect(file.disk.writes).toEqual([{ content: "# Notes\nfirst line\n", expectedMtimeMs: 1000, force: false }]);
	expect(editor.dirty).toBe(false);
	expect(saved).toEqual([[1010, 19]]);
	editor.dispose();

	const reopened = await open(file.deps());
	expect(reopened.draft).toBe("# Notes\nfirst line\n");
	expect(reopened.dirty).toBe(false);
});

it("keeps the outside write and the draft when the file changed just before the autosave", async () => {
	const file = fakeDisk("base\n");
	const editor = await open(file.deps());
	editor.edit("base\nmine\n");
	file.outside("base\ntheirs\n");
	await idle();
	expect(file.disk.content).toBe("base\ntheirs\n");
	expect(editor.draft).toBe("base\nmine\n");
	expect(editor.conflict).toBe(true);
	expect(editor.dirty).toBe(true);
	// Autosave holds at the conflict: more typing and more time never overwrite the other write.
	editor.edit("base\nmine, more\n");
	await idle();
	await idle();
	expect(file.disk.writes).toHaveLength(1);
	expect(file.disk.content).toBe("base\ntheirs\n");
	// The disk watch's own report of the outside write changes nothing either.
	await editor.diskChanged();
	expect(editor.draft).toBe("base\nmine, more\n");
	// Overwrite is the person's call.
	await editor.save({ force: true });
	expect(file.disk.content).toBe("base\nmine, more\n");
	expect(editor.conflict).toBe(false);
	expect(editor.dirty).toBe(false);
});

it("keeps what was typed while a save was in flight and saves it next over the new time", async () => {
	const file = fakeDisk("a\n");
	const editor = await open(file.deps());
	editor.edit("a\nb\n");
	file.disk.hold = true;
	await idle();
	expect(editor.saving).toBe(true);
	editor.edit("a\nb\nc\n");
	// The disk watch sees the write land before its answer: the echo is no outside change.
	const watch = editor.diskChanged();
	file.release();
	await watch;
	await vi.advanceTimersByTimeAsync(0);
	expect(editor.saving).toBe(false);
	expect(editor.draft).toBe("a\nb\nc\n");
	expect(editor.dirty).toBe(true);
	expect(editor.conflict).toBe(false);
	await idle();
	expect(file.disk.writes.map(write => [write.content, write.expectedMtimeMs])).toEqual([
		["a\nb\n", 1000],
		["a\nb\nc\n", 1010],
	]);
	expect(file.disk.content).toBe("a\nb\nc\n");
	expect(editor.dirty).toBe(false);
	// A later echo of the second write does not reload the document under the cursor.
	const generation = editor.generation;
	await editor.diskChanged();
	expect(editor.generation).toBe(generation);
});

it("keeps the draft and the host's file when a paired host's write fails, and retries only after the next edit", async () => {
	const file = fakeDisk("remote\n");
	const failed: unknown[] = [];
	const editor = await open(file.deps(failed));
	file.disk.linkDown = true;
	editor.edit("remote\nedit\n");
	await idle();
	await idle();
	await idle();
	expect(file.disk.writes).toHaveLength(1);
	expect(failed).toHaveLength(1);
	expect(file.disk.content).toBe("remote\n");
	expect(editor.draft).toBe("remote\nedit\n");
	expect(editor.dirty).toBe(true);
	file.disk.linkDown = false;
	editor.edit("remote\nedit!\n");
	await idle();
	expect(file.disk.content).toBe("remote\nedit!\n");
	expect(editor.dirty).toBe(false);
	expect(failed).toHaveLength(1);
});

it("holds autosave while the person is asked to discard, and an explicit save during a save runs after it", async () => {
	const file = fakeDisk("x");
	const editor = await open(file.deps());
	editor.edit("xy");
	editor.hold(true);
	await idle();
	expect(file.disk.writes).toHaveLength(0);
	editor.hold(false);
	file.disk.hold = true;
	await idle();
	editor.edit("xyz");
	const second = editor.save();
	file.release();
	await second;
	await vi.advanceTimersByTimeAsync(0);
	expect(file.disk.writes.map(write => write.content)).toEqual(["xy", "xyz"]);
	expect(editor.dirty).toBe(false);
});

it("keeps a draft typed while an outside change was being read, and marks the conflict", async () => {
	const file = fakeDisk("one");
	const deps = file.deps();
	const { promise: gate, resolve: open_ } = Promise.withResolvers<void>();
	const read = deps.read;
	let slow = false;
	deps.read = async () => {
		if (slow) await gate;
		return read();
	};
	const editor = await open(deps);
	file.outside("two");
	slow = true;
	const reload = editor.diskChanged();
	await vi.advanceTimersByTimeAsync(0);
	editor.edit("one, typed");
	open_();
	await reload;
	expect(editor.draft).toBe("one, typed");
	expect(editor.conflict).toBe(true);
	expect(file.disk.content).toBe("two");
	await idle();
	expect(file.disk.writes).toHaveLength(0);
});
