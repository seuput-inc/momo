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
 *
 * A Markdown file also has a Rich view (#77 unit 11, F04; `RichMarkdownEditor`, its own chunk) over the same draft
 * and the same saves: switching views without typing changes no byte. A file the workspace's
 * `.momo/formatters.json` names a formatter for gets Format (F05): the core runs the repository's command on the
 * draft only after the person allowed that config in this folder, and its text comes back into the draft as one edit
 * Undo takes back. A formatter that fails, times out or prints something unusable changes nothing; nothing it does
 * writes the file, which only a save does. Format on save runs on the person's Save and ⌘S, never on autosave, so
 * the text never changes under the cursor while they type.
 */
import { Save, WandSparkles } from "lucide-react";
import { Suspense, useCallback, useEffect, useReducer, useRef, useState } from "react";
import { FS_WRITE_MAX_BYTES, type IpcFsFormatResult } from "../../../../shared/ipc-types";
import { lazyChunk } from "../../../lib/chunk-load";
import { inlineFailure } from "../../../lib/error-detail";
import { useT } from "../../../lib/i18n";
import { useTabsStore } from "../../../stores/tabs";
import { toast, toastError } from "../../../stores/toast";
import {
	Banner,
	Button,
	InlineNotice,
	SegmentedChoice,
	TextEditor,
	type TextEditorHandle,
	type TextEditorLanguage,
} from "../../common";
import { FileEditorSaves } from "./file-editor-saves";
import type { ViewerKind } from "./file-kind";
import { keptDrafts } from "./kept-drafts";
import { NotebookEditor } from "./NotebookEditor";
import { offerUnsavedDraft } from "./unsaved-draft";
import { ViewerLoading } from "./viewer-chrome";

const loadRichMarkdown = () => import("./RichMarkdownEditor");
const RichMarkdownEditor = lazyChunk(loadRichMarkdown);

/** The workspace's formatter for this file, as the core read its config. */
type Formatter = { command: string[]; digest: string; trusted: boolean; onSave: boolean };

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

	const [view, setView] = useState<"source" | "rich">("source");
	const [formatter, setFormatter] = useState<Formatter | null>(null);
	const [formatConfigError, setFormatConfigError] = useState<string | null>(null);
	const [formatting, setFormatting] = useState(false);
	/** The person is asked to allow the formatter; the value is what they asked for (a Format or a save). */
	const [askTrust, setAskTrust] = useState<"format" | "save" | null>(null);
	const sourceEditor = useRef<TextEditorHandle | null>(null);
	const markdown = kind === "markdown";

	// The Rich view's chunk loads with a Markdown file, so switching to it never waits.
	useEffect(() => {
		if (markdown) void loadRichMarkdown().catch(() => {});
	}, [markdown]);

	const inspect = useCallback(async () => {
		try {
			const result = await window.omp.fs.format({ action: "inspect", path }, tabId);
			if (result.ok && result.action === "inspect" && result.configured && result.command && result.digest) {
				setFormatter({
					command: result.command,
					digest: result.digest,
					trusted: result.trusted,
					onSave: result.onSave,
				});
				setFormatConfigError(null);
			} else {
				setFormatter(null);
				setFormatConfigError(!result.ok && result.code === "bad_config" ? result.error : null);
			}
		} catch {
			setFormatter(null);
		}
	}, [path, tabId]);

	// Every text the editor loads asks again which formatter applies (the config may have changed with it).
	const ready = saves?.view.status === "ready";
	const generation = saves?.generation ?? 0;
	// biome-ignore lint/correctness/useExhaustiveDependencies: a new generation is a new load of the file, asked again.
	useEffect(() => {
		if (ready) void inspect();
	}, [ready, generation, inspect]);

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

	/** Puts `text` in the draft (through CodeMirror in the Source view, so its Undo takes it back); the new draft. */
	const applyText = (text: string): string => {
		if (sourceEditor.current) return sourceEditor.current.replace(text);
		saves.edit(saves.lineBreak === "\r\n" ? text.replace(/\r?\n/g, "\r\n") : text);
		return saves.draft;
	};

	const formatFailed = (result: Extract<IpcFsFormatResult, { ok: false }>, onSave: boolean) => {
		if (result.code === "untrusted" || result.code === "changed") {
			void inspect();
			setAskTrust(onSave ? "save" : "format");
			return;
		}
		toastError({ title: t(onSave ? "fileEditor.formatSkipped" : "fileEditor.formatFailed"), error: result });
	};

	/**
	 * Formats the draft as it is now; the formatted text, or null when nothing came back (the draft is then as it
	 * was). A draft edited while the formatter ran keeps the edit and drops the result.
	 */
	const format = async (current: Formatter, onSave: boolean): Promise<string | null> => {
		const before = saves.draft;
		setFormatting(true);
		try {
			const result = await window.omp.fs.format(
				{ action: "format", path, digest: current.digest, content: before },
				tabId,
			);
			if (!result.ok) {
				formatFailed(result, onSave);
				return null;
			}
			if (result.action !== "format") return null;
			if (saves.draft !== before) {
				toast({ variant: "warning", message: t("fileEditor.formatStale") });
				return null;
			}
			if (!result.changed) return before;
			const next = applyText(result.content);
			if (!onSave)
				toast({
					variant: "success",
					message: t("fileEditor.formatted", { formatter: result.formatter }),
					action: { label: t("fileEditor.undoFormat"), run: () => applyText(before) },
				});
			return next;
		} catch (cause) {
			toastError({ title: t("fileEditor.formatFailed"), error: cause });
			return null;
		} finally {
			setFormatting(false);
		}
	};

	/** Save and ⌘S: formatted first when the repository asks for it and the person allowed it (a refused or failed one saves the text as it is). */
	const saveNow = async () => {
		if (saving || formatting) return;
		if (formatter?.onSave && saves.dirty && !saves.conflict) {
			if (formatter.trusted) await format(formatter, true);
			else setAskTrust("save");
		}
		await saves.save();
	};

	const formatNow = () => {
		if (!formatter || formatting) return;
		if (!formatter.trusted) setAskTrust("format");
		else void format(formatter, false);
	};

	const allow = async () => {
		if (!formatter) return;
		const then = askTrust;
		setAskTrust(null);
		try {
			const result = await window.omp.fs.format({ action: "trust", path, digest: formatter.digest }, tabId);
			if (!result.ok) {
				formatFailed(result, false);
				return;
			}
			const allowed = { ...formatter, trusted: true };
			setFormatter(allowed);
			if (then === "format") void format(allowed, false);
		} catch (cause) {
			toastError({ title: t("fileEditor.formatFailed"), error: cause });
		}
	};

	const language: TextEditorLanguage =
		kind === "markdown" ? "markdown" : kind === "json" || kind === "notebook" ? "json" : "text";
	const rich = markdown && view === "rich";
	const text = (
		<TextEditor
			ariaLabel={t("fileViewer.editorLabel", { name })}
			autoFocus
			className="h-full"
			handle={sourceEditor}
			key={`${saves.generation}:${view}`}
			language={language}
			lineBreak={saves.lineBreak}
			lineNumbers
			onChange={value => saves.edit(value)}
			onSave={() => void saveNow()}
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
				{markdown && (
					<SegmentedChoice
						aria-label={t("fileEditor.view")}
						fit="content"
						onChange={setView}
						optionAttr="data-editor-view"
						options={[
							{ value: "source", label: t("fileEditor.viewSource") },
							{ value: "rich", label: t("fileEditor.viewRich") },
						]}
						value={view}
					/>
				)}
				{formatter && (
					<Button
						data-editor-format
						disabled={saving || saves.reloading}
						icon={<WandSparkles />}
						loading={formatting}
						onClick={formatNow}
						size="sm"
						title={formatter.command.join(" ")}
					>
						{t("fileEditor.format")}
					</Button>
				)}
				<Button
					disabled={!dirty || saving || formatting}
					icon={<Save />}
					loading={saving}
					onClick={() => void saveNow()}
					size="sm"
					variant="primary"
				>
					{t("fileViewer.save")}
				</Button>
			</div>
			{formatConfigError && (
				<div className="shrink-0 px-3 pt-2">
					<Banner compact onDismiss={() => setFormatConfigError(null)} variant="warning">
						{t("fileEditor.formatConfigBroken", { detail: formatConfigError })}
					</Banner>
				</div>
			)}
			{askTrust && formatter && (
				<div className="shrink-0 px-3 pt-2" data-format-trust>
					<Banner
						actions={
							<>
								<Button onClick={() => void allow()} size="sm" variant="primary">
									{t(askTrust === "format" ? "fileEditor.allowAndFormat" : "fileEditor.allow")}
								</Button>
								<Button onClick={() => setAskTrust(null)} size="sm">
									{t("fileEditor.notNow")}
								</Button>
							</>
						}
						live
						title={t("fileEditor.trustTitle")}
						variant="warning"
					>
						{t("fileEditor.trustMessage")}
						<code className="mt-1 block break-all font-mono text-sc-xs" data-format-command>
							{formatter.command.join(" ")}
						</code>
					</Banner>
				</div>
			)}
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
						onChange={value => saves.edit(saves.lineBreak === "\r\n" ? value.replace(/\r?\n/g, "\r\n") : value)}
						onSave={() => void saveNow()}
						path={path}
						tabId={tabId}
						text={saves.draft}
					/>
				</div>
			) : rich ? (
				<div className="min-h-0 flex-1 p-2">
					<Suspense fallback={<ViewerLoading />}>
						<RichMarkdownEditor
							ariaLabel={t("fileViewer.editorLabel", { name })}
							key={saves.generation}
							onChange={value => saves.edit(value)}
							onSave={() => void saveNow()}
							value={saves.draft}
						/>
					</Suspense>
				</div>
			) : (
				<div className="min-h-0 flex-1 p-2">{text}</div>
			)}
		</div>
	);
}
