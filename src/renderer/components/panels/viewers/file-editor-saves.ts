/**
 * The Files viewer's Edit, without React: one loaded document, its draft, and the single conditional save that the
 * Save button, ⌘S and autosave all go through (F01). A save carries the modification time the editor last loaded
 * or wrote, so a file that changed on disk meanwhile is `changed_on_disk` and never overwritten silently.
 *
 * What keeps both sides' content:
 * - A save writes the draft as it was when the save started and records that text as saved; the draft typed while
 *   the write was in flight stays in the editor, still unsaved, and the next autosave writes it over the new time.
 * - The disk watch's echo of the editor's own write is told apart by the modification time, so it never reloads the
 *   document under the cursor or raises a false conflict.
 * - A conflict (`changed_on_disk`, or a disk change while the draft is unsaved) holds autosave until the person
 *   picks Overwrite or Reload; a failed write (a paired host's dropped link, a disk error) holds it until the next
 *   edit, so autosave never loops on a failure.
 * - A disk reload that finds the person typed during the read keeps the draft and shows the conflict instead.
 *
 * - A save names the version the editor read or last wrote (`expectedVersion`, the SHA-256 the core reports): the
 *   core writes only while the file still holds those bytes, through a temp file and one rename, so two writers of
 *   one version never both win and a failed write (a full disk) leaves the file as it was (`fs/mutate.rs`).
 * - The conflict's Reload drops what was typed before the click and takes the disk's version as base and draft; the
 *   text field takes no typing while it reads, so the dropped draft never reaches the disk, and a read that fails
 *   keeps the editor as it is.
 * - The draft is the file's bytes: a file that is not UTF-8 (`lossy`) or mixes line endings stays read-only, and a
 *   CRLF file's edits are written with CRLF (`lineBreak`), so a save never rewrites what the person did not touch.
 *   So does a file whose read names no `version` (a host from before F01, which says nothing of `lossy` either and
 *   decodes an EUC-KR file with U+FFFD): only a host that hashed the whole file's bytes vouches that the text is them
 *   (the review of 1 Dec 2026, B1).
 * - Closing the editor never drops the draft silently: `close({flush: true})` writes what is unsaved (and again after
 *   a save in flight lands); only the person's Discard closes without it, and a draft no save can write is offered to
 *   the clipboard (`unsaved`).
 * - A draft the disk does not hold yet outlives the page (B2): while a conflict or a failed write holds it, and from
 *   the moment the editor closes with it, it is kept in the page's storage (`kept`, with the version it was typed
 *   on) until a save writes it, a Reload takes the disk's text or the person discards it. A reloaded page or a
 *   restarted app that opens the file again gets it back: over the same version as an unsaved draft autosave writes,
 *   over another as the conflict, never written over the outside change on its own.
 *
 * The autosave rules (suspend on a marked conflict, keep the draft typed during a save, ignore the echo of the
 * editor's own write) follow Orca's editor autosave (stablyai/orca, src/renderer/src/components/editor/autosave,
 * MIT; THIRD_PARTY_NOTICES.txt).
 */
import type { IpcFsMutateResult, IpcFsReadResult, IpcFsStatResult } from "../../../../shared/ipc-types";

/**
 * The one line break `text` uses, which its edits must keep: CRLF only when every break is CRLF, LF when no CR is in
 * it, and null for a mix (or lone CRs) that no single break can keep.
 */
export function lineBreakOf(text: string): "\n" | "\r\n" | null {
	if (!text.includes("\r")) return "\n";
	return /\r(?!\n)|(?<!\r)\n/.test(text) ? null : "\r\n";
}

/** Quiet time after the last keystroke before autosave writes the draft. */
export const AUTOSAVE_DELAY_MS = 1000;

export type ReadOnlyReason = "tooLarge" | "binary" | "encoding" | "lineEndings" | "unverified";

export type FileEditorView =
	| { status: "loading" }
	| { status: "error"; cause: unknown }
	| { status: "readOnly"; reason: ReadOnlyReason }
	| { status: "ready" };

function readOnlyReason(read: IpcFsReadResult): ReadOnlyReason | null {
	if (read.binary) return "binary";
	if (read.truncated) return "tooLarge";
	if (read.lossy) return "encoding";
	if (typeof read.version !== "string") return "unverified";
	return lineBreakOf(read.content) === null ? "lineEndings" : null;
}

/** A draft the disk does not hold, kept beyond the page, and the version of the file it was typed on. */
export interface KeptDraft {
	base: string;
	draft: string;
}

/** Where one file's kept draft lives (the page's storage, `kept-drafts.ts`). */
export interface KeptDraftStore {
	read(): KeptDraft | null;
	write(kept: KeptDraft): boolean;
	clear(): void;
}

export interface FileEditorSavesDeps {
	stat(): Promise<IpcFsStatResult>;
	read(): Promise<IpcFsReadResult>;
	write(content: string, expected: { mtimeMs: number; version: string }, force: boolean): Promise<IpcFsMutateResult>;
	changed(): void;
	saved(mtimeMs: number, size: number): void;
	failed(cause: unknown): void;
	unsaved?(draft: string, kept: boolean): void;
	kept?: KeptDraftStore;
	setTimer?: (run: () => void, ms: number) => unknown;
	clearTimer?: (timer: unknown) => void;
}

export class FileEditorSaves {
	readonly #deps: FileEditorSavesDeps;
	#view: FileEditorView = { status: "loading" };
	#saved = "";
	#mtimeMs = 0;
	/** SHA-256 of `#saved` (or of the kept draft's base on conflict); the editor takes no typing without it (B1). */
	#version: string | undefined = undefined;
	#kept = false;
	#draft = "";
	#edits = 0;
	#generation = 0;
	#loads = 0;
	#saving = false;
	#again = false;
	#recheck = false;
	#conflict = false;
	#failed = false;
	#held = false;
	#timer: unknown = null;
	#disposed = false;
	#closing = false;
	#reloading = false;
	#lineBreak: "\n" | "\r\n" = "\n";

	constructor(deps: FileEditorSavesDeps) {
		this.#deps = deps;
	}

	get view(): FileEditorView {
		return this.#view;
	}
	get draft(): string {
		return this.#draft;
	}
	get generation(): number {
		return this.#generation;
	}
	get saving(): boolean {
		return this.#saving;
	}
	get conflict(): boolean {
		return this.#conflict;
	}
	get reloading(): boolean {
		return this.#reloading;
	}
	get lineBreak(): "\n" | "\r\n" {
		return this.#lineBreak;
	}
	get dirty(): boolean {
		return this.#view.status === "ready" && this.#draft !== this.#saved;
	}

	/**
	 * Read the file. `open` and `discard` (the conflict's Reload) replace the draft; `disk` (an outside change seen
	 * on a clean editor) keeps a draft the person started typing during the read and marks the conflict instead.
	 * Reload takes the disk's version as the new base and draft: the editor takes no typing while it reads, so only
	 * what is typed after the version is in applies, on it, and the dropped draft never reaches the disk (the re-review
	 * of 1 Dec 2026, defect 01). A Reload whose read fails keeps the editor and the conflict as they were.
	 */
	async load(mode: "open" | "disk" | "discard" = "open"): Promise<void> {
		const load = ++this.#loads;
		const edits = this.#edits;
		const shown = this.#view.status === "ready";
		if (mode === "open") this.#conflict = false;
		if (mode === "discard") {
			this.#reloading = true;
			this.#changed();
		}
		this.#cancelTimer();
		const current = () => !this.#disposed && !this.#closing && load === this.#loads;
		const unread = (view: FileEditorView, cause: unknown) => {
			if (shown && (mode === "discard" || (mode === "disk" && this.#edits !== edits))) {
				this.#deps.failed(cause);
				return this.#show(this.#view);
			}
			this.#show(view);
		};
		try {
			// The time first: a change between the two reads then shows as a conflict, never as a lost edit.
			const stat = await this.#deps.stat();
			if (!current()) return;
			if (!stat.ok) return unread({ status: "error", cause: stat }, stat);
			const read = await this.#deps.read();
			if (!current()) return;
			if (!read.ok) return unread({ status: "error", cause: read }, read);
			const reason = readOnlyReason(read);
			if (reason) return unread({ status: "readOnly", reason }, read);
			if (mode === "disk" && this.#edits !== edits && this.#draft !== this.#saved) {
				this.#conflict = true;
				return this.#show(this.#view);
			}
			this.#saved = read.content;
			this.#mtimeMs = stat.mtimeMs;
			this.#version = read.version;
			this.#conflict = false;
			this.#failed = false;
			this.#draft = read.content;
			this.#lineBreak = lineBreakOf(read.content) ?? "\n";
			// The first text this editor shows: a draft an earlier page kept for the file comes back over it.
			if (!shown) this.#restore(read.content, read.version as string);
			this.#generation++;
			this.#show({ status: "ready" });
		} catch (cause) {
			if (current()) unread({ status: "error", cause }, cause);
		} finally {
			// The latest read ends the Reload's, also one that overtook it (an outside change read meanwhile).
			if (load === this.#loads && this.#reloading) {
				this.#reloading = false;
				this.#changed();
			}
		}
	}

	edit(text: string): void {
		if (this.#reloading || this.#draft === text) return;
		this.#draft = text;
		this.#edits++;
		this.#failed = false;
		this.#changed();
		this.#schedule();
	}

	/** Hold autosave while the person is asked whether to drop the edits; release it after. */
	hold(held: boolean): void {
		if (this.#held === held) return;
		this.#held = held;
		if (held) this.#cancelTimer();
		else this.#schedule();
	}

	/**
	 * The one save: the Save button and ⌘S (`{}`), the conflict's Overwrite (`{force}`) and autosave (`{auto}`).
	 * Autosave never forces and stops at a conflict, a failure or a hold.
	 */
	async save({ force = false, auto = false }: { force?: boolean; auto?: boolean } = {}): Promise<void> {
		if (this.#disposed || this.#view.status !== "ready") return;
		if (this.#closing && (this.#conflict || this.#failed)) return;
		if (this.#saving) {
			if (!auto) this.#again = true;
			return;
		}
		if (auto && (this.#conflict || this.#failed || this.#held)) return;
		if (!force && this.#draft === this.#saved) return;
		const version = this.#version;
		if (version === undefined) return;
		this.#cancelTimer();
		const content = this.#draft;
		this.#saving = true;
		this.#changed();
		try {
			const result = await this.#deps.write(content, { mtimeMs: this.#mtimeMs, version }, force);
			if (this.#disposed) return;
			if (result.ok && typeof result.mtimeMs === "number" && typeof result.version === "string") {
				// Only the text this write carried is saved; a draft typed meanwhile stays unsaved and is saved next.
				this.#saved = content;
				this.#mtimeMs = result.mtimeMs;
				this.#version = result.version;
				this.#conflict = false;
				this.#failed = false;
				this.#deps.saved(result.mtimeMs, new TextEncoder().encode(content).byteLength);
			} else if (result.code === "changed_on_disk") this.#conflict = true;
			else this.#fail(result);
		} catch (cause) {
			if (this.#disposed) return;
			this.#fail(cause);
		} finally {
			this.#saving = false;
		}
		const again = this.#again;
		this.#again = false;
		this.#changed();
		if (this.#closing) {
			// Closed while this write was on its way: what is still unsaved (typed meanwhile, or an undo back to the
			// text on disk before) is written now; a draft no save can write is offered to the person.
			await this.#flushClosing();
			return;
		}
		if (this.#recheck) {
			this.#recheck = false;
			await this.diskChanged();
		}
		if (again) await this.save();
		else this.#schedule();
	}

	/**
	 * The panel's disk watch saw the file's time change. The echo of this editor's own write has the time the write
	 * returned and is ignored; another change reloads a clean editor and marks the conflict on unsaved edits.
	 */
	async diskChanged(): Promise<void> {
		if (this.#disposed || this.#closing) return;
		if (this.#view.status !== "ready") return this.load("disk");
		if (this.#saving) {
			this.#recheck = true;
			return;
		}
		let stat: IpcFsStatResult;
		try {
			stat = await this.#deps.stat();
		} catch {
			return;
		}
		if (this.#disposed || this.#saving || !stat.ok || stat.mtimeMs === this.#mtimeMs) return;
		if (this.#draft !== this.#saved) {
			this.#conflict = true;
			this.#cancelTimer();
			this.#changed();
			return;
		}
		await this.load("disk");
	}

	/**
	 * The editor goes. `flush` (anything but the person's Discard): an unsaved draft is written now, or after the save
	 * on its way; one no save can write (a conflict, a failure) is offered to the person instead of vanishing.
	 */
	close({ flush }: { flush: boolean }): void {
		this.#cancelTimer();
		this.#held = false;
		if (!flush || this.#view.status !== "ready") {
			// The person's Discard lets a kept draft go too.
			if (!flush) this.#deps.kept?.clear();
			this.#kept = false;
			this.#disposed = true;
			return;
		}
		this.#closing = true;
		// The page may go before any save below lands (a reload, a quit): the draft is kept first.
		this.#keep();
		if (!this.#saving) void this.#flushClosing();
	}

	dispose(): void {
		this.close({ flush: false });
	}

	#fail(cause: unknown): void {
		this.#failed = true;
		this.#deps.failed(cause);
	}

	#flushClosing(): Promise<void> | undefined {
		if (this.#draft === this.#saved) return;
		if (this.#conflict || this.#failed) this.#deps.unsaved?.(this.#draft, this.#kept);
		else return this.save();
	}

	/** A draft an earlier page kept for this file, over the text just read (`content`, of `version`). */
	#restore(content: string, version: string): void {
		const kept = this.#deps.kept?.read();
		if (!kept) return;
		// The closing page's save wrote it after all.
		if (kept.draft === content) {
			this.#deps.kept?.clear();
			return;
		}
		this.#draft = kept.draft;
		this.#kept = true;
		// Typed on another version than the disk's now: the conflict, as it was when the page went. The draft's version
		// stays the one it was typed on, so a plain save is still `changed_on_disk` and a second reload finds it again.
		if (kept.base !== version) {
			this.#conflict = true;
			this.#version = kept.base;
		}
	}

	/**
	 * The page's copy follows the draft: written while the disk cannot take it (a conflict, a failed write, a close)
	 * and while one is held, dropped once the disk holds the draft (a save, a Reload).
	 */
	#keep(): void {
		const kept = this.#deps.kept;
		if (!kept || this.#disposed || this.#view.status !== "ready" || this.#version === undefined) return;
		if (!this.dirty) {
			if (this.#kept) kept.clear();
			this.#kept = false;
			return;
		}
		if (!(this.#kept || this.#conflict || this.#failed || this.#closing)) return;
		this.#kept = kept.write({ base: this.#version, draft: this.#draft });
		// Never an older draft left behind where this one could not go.
		if (!this.#kept) kept.clear();
	}

	#changed(): void {
		this.#keep();
		this.#deps.changed();
	}

	#show(view: FileEditorView): void {
		this.#view = view;
		this.#changed();
		this.#schedule();
	}

	#schedule(): void {
		this.#cancelTimer();
		if (
			this.#disposed ||
			this.#closing ||
			this.#saving ||
			this.#conflict ||
			this.#failed ||
			this.#held ||
			!this.dirty
		)
			return;
		const setTimer = this.#deps.setTimer ?? ((run, ms) => setTimeout(run, ms));
		this.#timer = setTimer(() => {
			this.#timer = null;
			void this.save({ auto: true });
		}, AUTOSAVE_DELAY_MS);
	}

	#cancelTimer(): void {
		if (this.#timer === null) return;
		(this.#deps.clearTimer ?? (timer => clearTimeout(timer as ReturnType<typeof setTimeout>)))(this.#timer);
		this.#timer = null;
	}
}
