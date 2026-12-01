/**
 * F01: the Files viewer's Edit autosaves through the one conditional save, and neither the disk nor the draft is
 * lost when writes race: an outside write just before the save, typing while the save is in flight, a paired host's
 * failed write. A fake disk holds one file and answers `fs.mutate` `write` as the core does (`changed_on_disk` when
 * the time differs, unless forced). The races follow Orca's editor-autosave-conflict-flow.test.ts (stablyai/orca,
 * MIT; THIRD_PARTY_NOTICES.txt).
 */
import { EditorState } from "@codemirror/state";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { IpcFsMutateResult } from "../../../../shared/ipc-types";
import { AUTOSAVE_DELAY_MS, FileEditorSaves, type KeptDraft, type KeptDraftStore } from "./file-editor-saves";

/** The page's storage for one file's kept draft, which outlives the page (a reload, a restart). */
function pageStorage(): KeptDraftStore & { held: KeptDraft | null } {
	const store = {
		held: null as KeptDraft | null,
		read: () => (store.held ? { ...store.held } : null),
		write: (draft: KeptDraft) => {
			store.held = { ...draft };
			return true;
		},
		clear: () => {
			store.held = null;
		},
	};
	return store;
}

interface Write {
	content: string;
	expectedMtimeMs: number;
	expectedVersion: string | undefined;
	force: boolean;
}

/** One file on a disk whose clock moves with every write. */
function fakeDisk(initial: string) {
	const disk = {
		content: initial,
		mtimeMs: 1000,
		writes: [] as Write[],
		linkDown: false,
		hold: false,
		/** The next read waits for `readGate` (a slow host). */
		readGate: null as Promise<void> | null,
		readFails: false,
		/** The core read the whole file but it is not UTF-8 (`fs.readText` `lossy`). */
		lossy: false,
		/** A host from before F01: its read says neither `version` nor `lossy`, whatever the bytes are. */
		legacy: false,
	};
	/** The core's version of the bytes on disk (its SHA-256 there; the text itself stands in here). */
	const version = () => `v:${disk.content}`;
	const held: Array<() => void> = [];
	const apply = (write: Write): IpcFsMutateResult => {
		// As the core: the version the editor read decides, the time only for an older client.
		const stale =
			write.expectedVersion !== undefined
				? write.expectedVersion !== version()
				: write.expectedMtimeMs !== disk.mtimeMs;
		if (!write.force && stale)
			return { ok: false, code: "changed_on_disk", error: "The file changed on disk since it was opened" };
		disk.content = write.content;
		disk.mtimeMs += 10;
		return { ok: true, path: "notes.md", mtimeMs: disk.mtimeMs, version: version() };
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
		deps(
			failed: unknown[] = [],
			saved: Array<[number, number]> = [],
			unsaved: string[] = [],
			kept: KeptDraftStore | undefined = undefined,
		) {
			return {
				...(kept ? { kept } : {}),
				stat: async () => ({ ok: true, mtimeMs: disk.mtimeMs, size: disk.content.length }),
				read: async () => {
					const gate = disk.readGate;
					disk.readGate = null;
					if (gate) await gate;
					if (disk.readFails)
						return { ok: false, content: "", truncated: false, binary: false, size: 0, error: "Link lost" };
					return {
						ok: true,
						content: disk.content,
						truncated: false,
						binary: false,
						size: disk.content.length,
						...(disk.legacy ? {} : { version: version(), ...(disk.lossy ? { lossy: true } : {}) }),
					};
				},
				write: (
					content: string,
					expected: { mtimeMs: number; version: string | undefined },
					force: boolean,
				): Promise<IpcFsMutateResult> => {
					const write = { content, expectedMtimeMs: expected.mtimeMs, expectedVersion: expected.version, force };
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
				unsaved: (draft: string) => unsaved.push(draft),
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
	expect(file.disk.writes).toEqual([
		{ content: "# Notes\nfirst line\n", expectedMtimeMs: 1000, expectedVersion: "v:# Notes\n", force: false },
	]);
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

it("takes the disk's version on the conflict's Reload: the outside change stays, later typing applies on it (defect 01)", async () => {
	const file = fakeDisk("one");
	const failed: unknown[] = [];
	const editor = await open(file.deps(failed));
	editor.edit("one, mine");
	file.outside("upstream");
	await idle();
	expect(editor.conflict).toBe(true);
	// Reload: the host answers slowly; the editor takes no typing until the disk's version is in.
	const { promise, resolve } = Promise.withResolvers<void>();
	file.disk.readGate = promise;
	const reload = editor.load("discard");
	await vi.advanceTimersByTimeAsync(0);
	const during = editor.reloading;
	editor.edit("one, mine!");
	resolve();
	await reload;
	await idle();
	// The outside change is never overwritten by the draft the person chose to drop.
	expect(file.disk.content).toBe("upstream");
	expect(editor.draft).toBe("upstream");
	expect(editor.conflict).toBe(false);
	expect(editor.dirty).toBe(false);
	expect([during, editor.reloading]).toEqual([true, false]);
	// Typing after the reload edits the disk's version, and saves over it.
	editor.edit("upstream, then mine");
	await idle();
	expect(file.disk.content).toBe("upstream, then mine");
	// A reload whose read fails keeps the editor as it was and says so.
	file.outside("three");
	editor.edit("again");
	await idle();
	file.disk.readFails = true;
	await editor.load("discard");
	expect(editor.view.status).toBe("ready");
	expect(editor.draft).toBe("again");
	expect(editor.reloading).toBe(false);
	expect(failed.length).toBeGreaterThan(0);
});

it("writes the draft when the editor closes before autosave, and again after a save in flight lands", async () => {
	const file = fakeDisk("base");
	const editor = await open(file.deps());
	// Changes' Done within the second: the draft is written, not dropped with the timer.
	editor.edit("base, edited");
	editor.close({ flush: true });
	await vi.advanceTimersByTimeAsync(0);
	expect(file.disk.content).toBe("base, edited");

	// An undo back to the text on disk while a save is on its way, then close: the undone text wins.
	const second = await open(file.deps());
	second.edit("base, edited, more");
	file.disk.hold = true;
	await idle();
	second.edit("base, edited");
	second.close({ flush: true });
	file.release();
	await vi.advanceTimersByTimeAsync(0);
	expect(file.disk.content).toBe("base, edited");
});

it("offers a draft no save can write when the editor closes, and Discard drops it", async () => {
	const file = fakeDisk("x");
	const unsaved: string[] = [];
	const editor = await open(file.deps([], [], unsaved));
	editor.edit("x, mine");
	file.outside("x, theirs");
	await idle();
	expect(editor.conflict).toBe(true);
	editor.close({ flush: true });
	expect(unsaved).toEqual(["x, mine"]);
	expect(file.disk.content).toBe("x, theirs");
	const dropped = await open(file.deps([], [], unsaved));
	dropped.edit("x, never");
	dropped.close({ flush: false });
	await idle();
	expect(file.disk.content).toBe("x, theirs");
	expect(unsaved).toEqual(["x, mine"]);
});

it("ends the Reload's read-only spell when an outside change's read overtakes it", async () => {
	// The conflict's Reload left the text field read-only for good when an outside change read meanwhile became the
	// latest load: every later keystroke was dropped.
	const file = fakeDisk("one");
	const editor = await open(file.deps());
	editor.edit("one, mine");
	file.outside("two");
	await idle();
	expect(editor.conflict).toBe(true);
	// Typed back to the text it loaded: the conflict stays, the draft is clean.
	editor.edit("one");
	const { promise, resolve } = Promise.withResolvers<void>();
	file.disk.readGate = promise;
	const reload = editor.load("discard");
	await vi.advanceTimersByTimeAsync(0);
	expect(editor.reloading).toBe(true);
	file.outside("three");
	await editor.diskChanged();
	resolve();
	await reload;
	expect(editor.draft).toBe("three");
	expect(editor.reloading).toBe(false);
	editor.edit("three, typed");
	await idle();
	expect(file.disk.content).toBe("three, typed");
});

it("keeps a file that is not UTF-8 or mixes line endings read-only, and never writes it", async () => {
	// Saving them rewrote what the person never touched: every non-UTF-8 byte as U+FFFD, every line break as one kind.
	const korean = fakeDisk("\uFFFD\uFFFD\n");
	korean.disk.lossy = true;
	const lossy = await open(korean.deps());
	expect(lossy.view).toEqual({ status: "readOnly", reason: "encoding" });
	const mixed = fakeDisk("one\r\ntwo\nthree\r\n");
	const mixes = await open(mixed.deps());
	expect(mixes.view).toEqual({ status: "readOnly", reason: "lineEndings" });
	for (const editor of [lossy, mixes]) {
		editor.edit("changed");
		await editor.save({ force: true });
	}
	await idle();
	expect([korean.disk.writes, mixed.disk.writes]).toEqual([[], []]);
});

it("writes a CRLF file's edits with CRLF, also text pasted with LF", async () => {
	// The text field joined every line with LF, so one keystroke rewrote all of a Windows file's line breaks.
	const file = fakeDisk("one\r\ntwo\r\n");
	const editor = await open(file.deps());
	expect(editor.lineBreak).toBe("\r\n");
	// As TextEditor does: CodeMirror's document, given back with the file's own line break.
	const state = EditorState.create({ doc: editor.draft });
	const pasted = state.update({ changes: { from: state.doc.length, insert: "three\nfour" } }).state;
	editor.edit(pasted.doc.sliceString(0, undefined, editor.lineBreak));
	await idle();
	expect(file.disk.content).toBe("one\r\ntwo\r\nthree\r\nfour");
	// A plain LF file stays LF.
	const unix = fakeDisk("a\nb");
	expect((await open(unix.deps())).lineBreak).toBe("\n");
});

it("keeps a file from a host that names no version read-only, so its bytes are never written (B1)", async () => {
	// A host from before F01 answers an EUC-KR "한글" decoded with U+FFFD and says neither `lossy` nor `version`: the
	// editor took it as text and autosave wrote U+FFFD over the Korean bytes.
	const korean = fakeDisk("\uFFFD\uFFFD\uFFFD\uFFFD");
	korean.disk.legacy = true;
	const editor = await open(korean.deps());
	expect(editor.view).toEqual({ status: "readOnly", reason: "unverified" });
	editor.edit("\uFFFD\uFFFD\uFFFD\uFFFD!");
	await idle();
	await editor.save();
	await editor.save({ force: true });
	expect(korean.disk.writes).toEqual([]);
	expect(korean.disk.content).toBe("\uFFFD\uFFFD\uFFFD\uFFFD");
});

it("brings a conflict's draft back with the conflict after the page reloads, until the person resolves it (B2)", async () => {
	// The page reloaded with the conflict bar up: the draft lived only on a toast of the page that went, so the
	// reloaded page showed the disk's text and nothing to recover (and nine toasts evicted the oldest draft anyway).
	const file = fakeDisk("plan");
	const page = pageStorage();
	const unsaved: string[] = [];
	const editor = await open(file.deps([], [], unsaved, page));
	editor.edit("plan, mine");
	file.outside("plan, theirs");
	await idle();
	expect(editor.conflict).toBe(true);
	// The page goes (pagehide): no save can write the draft.
	editor.close({ flush: true });
	expect(unsaved).toEqual(["plan, mine"]);
	expect(file.disk.content).toBe("plan, theirs");

	const reloaded = await open(file.deps([], [], [], page));
	expect(reloaded.view).toEqual({ status: "ready" });
	expect(reloaded.draft).toBe("plan, mine");
	expect(reloaded.conflict).toBe(true);
	expect(reloaded.dirty).toBe(true);
	// Autosave never writes over the outside change on its own.
	await idle();
	expect(file.disk.content).toBe("plan, theirs");
	// A second reload still finds it: only the person's answer lets it go.
	reloaded.close({ flush: true });
	const again = await open(file.deps([], [], [], page));
	expect(again.draft).toBe("plan, mine");
	expect(again.conflict).toBe(true);
	await again.save({ force: true });
	expect(file.disk.content).toBe("plan, mine");
	expect(page.held).toBeNull();
});

it("keeps a draft whose save failed across a reload, and lets it go when Reload or Discard drops it (B2)", async () => {
	const file = fakeDisk("base");
	const page = pageStorage();
	const editor = await open(file.deps([], [], [], page));
	editor.edit("base, offline");
	file.disk.linkDown = true;
	await idle();
	// The page reloads before the link is back: the draft is kept, and the disk still holds its base.
	editor.close({ flush: true });
	file.disk.linkDown = false;
	const reloaded = await open(file.deps([], [], [], page));
	expect(reloaded.draft).toBe("base, offline");
	expect(reloaded.conflict).toBe(false);
	// Its base is still on disk: autosave writes it.
	await idle();
	expect(file.disk.content).toBe("base, offline");
	expect(page.held).toBeNull();

	// A conflict's Reload drops the kept draft; so does Discard.
	const second = await open(file.deps([], [], [], page));
	second.edit("mine");
	file.outside("theirs");
	await idle();
	second.close({ flush: true });
	const third = await open(file.deps([], [], [], page));
	expect(third.conflict).toBe(true);
	await third.load("discard");
	expect(third.draft).toBe("theirs");
	expect(page.held).toBeNull();
	third.edit("theirs, mine");
	file.outside("theirs, again");
	await idle();
	third.close({ flush: false });
	expect(page.held).toBeNull();
	const fourth = await open(file.deps([], [], [], page));
	expect(fourth.draft).toBe("theirs, again");
	expect(fourth.dirty).toBe(false);
});

it("forgets a kept draft the closing page's save wrote after all (B2)", async () => {
	// The page went while its flush was on the way: the draft was kept in case it never landed; it did.
	const file = fakeDisk("start");
	const page = pageStorage();
	const editor = await open(file.deps([], [], [], page));
	editor.edit("start, flushed");
	page.write({ base: "v:start", draft: "start, flushed" });
	file.outside("start, flushed");
	const reopened = await open(file.deps([], [], [], page));
	expect(reopened.draft).toBe("start, flushed");
	expect(reopened.dirty).toBe(false);
	expect(reopened.conflict).toBe(false);
	expect(page.held).toBeNull();
});
