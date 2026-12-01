/**
 * The Files viewer's Edit (C2): the whole text file in a CodeMirror field,
 * saved through the confined `fs.mutate` write (also on a paired host's tab).
 * A save carries the modification time the editor loaded, so a file that
 * changed on disk meanwhile is never overwritten silently: the editor offers
 * to save anyway or to load the disk version. Edits also save themselves a
 * second after the last keystroke (F01): Save, ⌘S and autosave are the one
 * conditional save in `file-editor-saves.ts`, which keeps both the disk and the
 * draft through racing writes. Files over main's 2 MB text cap or that aren't
 * text stay read-only.
 */
import { Save } from "lucide-react";
import { useEffect, useReducer, useRef, useState } from "react";
import { FS_WRITE_MAX_BYTES } from "../../../../shared/ipc-types";
import { inlineFailure } from "../../../lib/error-detail";
import { useT } from "../../../lib/i18n";
import { useTabsStore } from "../../../stores/tabs";
import { toastError } from "../../../stores/toast";
import { Banner, Button, InlineNotice, TextEditor, type TextEditorLanguage } from "../../common";
import { FileEditorSaves } from "./file-editor-saves";
import type { ViewerKind } from "./file-kind";
import { keptDrafts } from "./kept-drafts";
import { NotebookEditor } from "./NotebookEditor";
import { offerUnsavedDraft } from "./unsaved-draft";
import { ViewerLoading } from "./viewer-chrome";

/** Why a file opens read-only in the editor, as the banner says it. */
const READ_ONLY_REASONS = {
	tooLarge: "fileViewer.editTooLarge",
	binary: "fileViewer.editBinary",
	encoding: "fileViewer.editEncoding",
	lineEndings: "fileViewer.editLineEndings",
	unverified: "fileViewer.editUnverified",
} as const;

/** Viewer kinds whose file is plain text the editor can hold. */
export const EDITABLE_KINDS: Partial<Record<ViewerKind, true>> = {
	markdown: true,
	code: true,
	json: true,
	html: true,
	mermaid: true,
	csv: true,
	// Cells edited and run in the notebook's kernel (NotebookEditor); the file's text when it is not a notebook.
	notebook: true,
};

export function FileEditor({
	path,
	tabId,
	kind,
	diskRevision,
	autosaveHeld = false,
	discarded,
	onSaved,
	onDirtyChange,
}: {
	path: string;
	tabId: string | undefined;
	kind: ViewerKind;
	/** Bumped by the panel's disk watch when the file changed outside this editor. */
	diskRevision: number;
	/** The person is being asked whether to drop the edits: autosave waits for the answer. */
	autosaveHeld?: boolean;
	/** Set by the person's Discard before the editor goes: the only close that does not write an unsaved draft. */
	discarded?: { current: boolean };
	/** The new modification time and byte size after a save: the disk watch must not take the write for an outside change, and the header's size follows it. */
	onSaved: (mtimeMs: number, size: number) => void;
	onDirtyChange: (dirty: boolean) => void;
}) {
	const t = useT();
	const [, rerender] = useReducer((value: number) => value + 1, 0);
	const [saves, setSaves] = useState<FileEditorSaves | null>(null);
	const onSavedRef = useRef(onSaved);
	onSavedRef.current = onSaved;
	const tRef = useRef(t);
	tRef.current = t;
	const discardedRef = useRef(discarded);
	discardedRef.current = discarded;

	useEffect(() => {
		// Whose computer and which folder the file is read in, as the tab says when the editor opens.
		const tab = useTabsStore.getState().tabs.find(entry => entry.id === tabId);
		const editor = new FileEditorSaves({
			stat: () => window.omp.fs.stat(path, tabId),
			read: () => window.omp.fs.read(path, FS_WRITE_MAX_BYTES, tabId),
			write: (content, expected, force) =>
				window.omp.fs.mutate(
					{
						op: "write",
						path,
						content,
						expectedMtimeMs: expected.mtimeMs,
						expectedVersion: expected.version,
						...(force ? { force: true } : {}),
					},
					tabId,
				),
			changed: rerender,
			saved: (mtimeMs, size) => onSavedRef.current(mtimeMs, size),
			failed: error => toastError({ title: tRef.current("fileViewer.saveFailed"), error }),
			// Closed with a draft no save could write: the text goes to the clipboard on one click, never lost unseen, and
			// the page's storage keeps it for the next time the file is edited, past a reload or a restart (B2).
			unsaved: (draft, kept) => offerUnsavedDraft(path.split("/").pop() ?? path, draft, tRef.current, kept),
			kept: keptDrafts(tab?.device, tab?.cwd ?? "", path),
		});
		setSaves(editor);
		void editor.load();
		// The window closing or reloading unmounts nothing: the draft is written as the editor's own close writes it
		// (the re-review of 1 Dec 2026, defect 02).
		const leaving = () => editor.close({ flush: !discardedRef.current?.current });
		window.addEventListener("pagehide", leaving);
		return () => {
			window.removeEventListener("pagehide", leaving);
			leaving();
		};
	}, [path, tabId]);

	const name = path.split("/").pop() ?? path;
	const dirty = saves?.dirty ?? false;
	useEffect(() => onDirtyChange(dirty), [dirty, onDirtyChange]);
	useEffect(() => saves?.hold(autosaveHeld), [saves, autosaveHeld]);

	// An outside change: a clean editor follows it; unsaved edits are kept and the conflict is shown.
	const seenRevision = useRef(diskRevision);
	useEffect(() => {
		if (diskRevision === seenRevision.current) return;
		seenRevision.current = diskRevision;
		void saves?.diskChanged();
	}, [diskRevision, saves]);

	const state = saves?.view ?? { status: "loading" };
	if (state.status === "loading") {
		return <ViewerLoading />;
	}
	if (state.status === "error") {
		const failure = inlineFailure(state.cause, t("filesPanel.readFailed"));
		return (
			<div className="p-3">
				<InlineNotice detail={failure.cause} live title={failure.message} tone="danger" />
			</div>
		);
	}
	if (state.status === "readOnly") {
		return (
			<div className="p-3">
				<Banner live variant="warning">
					{t(READ_ONLY_REASONS[state.reason])}
				</Banner>
			</div>
		);
	}
	if (!saves) return <ViewerLoading />;
	const saving = saves.saving;
	const language: TextEditorLanguage =
		kind === "markdown" ? "markdown" : kind === "json" || kind === "notebook" ? "json" : "text";
	const text = (
		<TextEditor
			ariaLabel={t("fileViewer.editorLabel", { name })}
			autoFocus
			className="h-full"
			key={saves.generation}
			language={language}
			lineBreak={saves.lineBreak}
			lineNumbers
			onChange={value => saves.edit(value)}
			onSave={() => void saves.save()}
			readOnly={saves.reloading}
			value={saves.draft}
		/>
	);
	return (
		<div className="flex h-full min-h-0 flex-col" data-file-editor>
			<div className="flex shrink-0 items-center gap-2 border-b border-(--sc-divider) px-3 py-1.5">
				<span aria-live="polite" className="me-auto text-sc-xs text-(--sc-text-muted)" data-editor-status>
					{saving ? t("common.saving") : dirty ? t("common.unsaved") : t("common.saved")}
				</span>
				<Button
					disabled={!dirty || saving}
					icon={<Save />}
					loading={saving}
					onClick={() => void saves.save()}
					size="sm"
					variant="primary"
				>
					{t("fileViewer.save")}
				</Button>
			</div>
			{saves.conflict && (
				<div className="shrink-0 px-3 pt-2">
					<Banner
						actions={
							<>
								<Button disabled={saving} onClick={() => void saves.save({ force: true })} size="sm">
									{t("fileViewer.overwrite")}
								</Button>
								<Button disabled={saving} onClick={() => void saves.load("discard")} size="sm">
									{t("fileViewer.reloadDisk")}
								</Button>
							</>
						}
						live
						variant="warning"
					>
						{t("fileViewer.changedOnDisk")}
					</Banner>
				</div>
			)}
			{kind === "notebook" ? (
				<div className="min-h-0 flex-1">
					<NotebookEditor
						fallback={<div className="h-full p-2">{text}</div>}
						generation={saves.generation}
						// The notebook view writes LF; a CRLF file keeps its line endings (F01).
						onChange={value =>
							saves.edit(saves.lineBreak === "\r\n" ? value.replace(/\r?\n/g, "\r\n") : value)
						}
						onSave={() => void saves.save()}
						path={path}
						tabId={tabId}
						text={saves.draft}
					/>
				</div>
			) : (
				<div className="min-h-0 flex-1 p-2">{text}</div>
			)}
		</div>
	);
}
