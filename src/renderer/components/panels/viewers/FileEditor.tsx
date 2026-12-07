/**
 * The Files viewer's Edit (C2): text file in CodeMirror, Rich Markdown view (F04),
 * Jupyter notebook editor (F03), and repository formatter (F05), all backed by the
 * single conditional save path in `file-editor-saves.ts` (F01).
 */
import { Save, WandSparkles } from "lucide-react";
import { Suspense, useCallback, useEffect, useReducer, useRef, useState } from "react";
import { FS_WRITE_MAX_BYTES, type IpcFsFormatRequest, type IpcFsFormatResult } from "../../../../shared/ipc-types";
import { lazyChunk } from "../../../lib/chunk-load";
import { inlineFailure } from "../../../lib/error-detail";
import { basename } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { useTabsStore } from "../../../stores/tabs";
import { toast, toastError } from "../../../stores/toast";
import {
	Banner,
	Button,
	SegmentedChoice,
	TextEditor,
	type TextEditorHandle,
	type TextEditorLanguage,
} from "../../common";
import { useLatest } from "../panel-hooks";
import { FileEditorSaves } from "./file-editor-saves";
import type { ViewerKind } from "./file-kind";
import { keptDrafts } from "./kept-drafts";
import { NotebookEditor } from "./NotebookEditor";
import { offerUnsavedDraft } from "./unsaved-draft";
import { EditorBanner, ViewerFailure, ViewerLoading } from "./viewer-chrome";

const loadRichMarkdown = () => import("./RichMarkdownEditor");
const RichMarkdownEditor = lazyChunk(loadRichMarkdown);

type Formatter = { command: string[]; digest: string; trusted: boolean; onSave: boolean };

const READ_ONLY_REASONS = {
	tooLarge: "fileViewer.editTooLarge",
	binary: "fileViewer.editBinary",
	encoding: "fileViewer.editEncoding",
	lineEndings: "fileViewer.editLineEndings",
	unverified: "fileViewer.editUnverified",
} as const;

const toFileEol = (text: string, lineBreak: "\n" | "\r\n") =>
	lineBreak === "\r\n" ? text.replace(/\r?\n/g, "\r\n") : text;

/** Viewer kinds whose file is plain text the editor can hold. */
export const EDITABLE_KINDS: Partial<Record<ViewerKind, true>> = {
	markdown: true,
	code: true,
	json: true,
	html: true,
	mermaid: true,
	csv: true,
	notebook: true,
};

interface FileEditorProps {
	path: string;
	tabId: string | undefined;
	kind: ViewerKind;
	diskRevision: number;
	autosaveHeld?: boolean;
	discarded?: { current: boolean };
	onSaved: (mtimeMs: number, size: number) => void;
	onDirtyChange: (dirty: boolean) => void;
}

export function FileEditor({
	path,
	tabId,
	kind,
	diskRevision,
	autosaveHeld = false,
	discarded,
	onSaved,
	onDirtyChange,
}: FileEditorProps) {
	const t = useT();
	const [, rerender] = useReducer((value: number) => value + 1, 0);
	const [saves, setSaves] = useState<FileEditorSaves | null>(null);
	const onSavedRef = useLatest(onSaved);
	const tRef = useLatest(t);
	const discardedRef = useLatest(discarded);
	const name = basename(path);

	useEffect(() => {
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
			unsaved: (draft, kept) => offerUnsavedDraft(basename(path), draft, tRef.current, kept),
			kept: keptDrafts(tab?.device, tab?.cwd ?? "", path),
		});
		setSaves(editor);
		void editor.load();
		// Window close/reload unmounts nothing: write the draft on pagehide too (defect 02).
		const leaving = () => editor.close({ flush: !discardedRef.current?.current });
		window.addEventListener("pagehide", leaving);
		return () => {
			window.removeEventListener("pagehide", leaving);
			leaving();
		};
	}, [path, tabId, onSavedRef, tRef, discardedRef]);

	const dirty = saves?.dirty ?? false;
	useEffect(() => onDirtyChange(dirty), [dirty, onDirtyChange]);
	useEffect(() => saves?.hold(autosaveHeld), [saves, autosaveHeld]);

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
	const [askTrust, setAskTrust] = useState<"format" | "save" | null>(null);
	const sourceEditor = useRef<TextEditorHandle | null>(null);
	const markdown = kind === "markdown";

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

	const ready = saves?.view.status === "ready";
	const generation = saves?.generation ?? 0;
	// biome-ignore lint/correctness/useExhaustiveDependencies: a new generation is a new load of the file, asked again.
	useEffect(() => {
		if (ready) void inspect();
	}, [ready, generation, inspect]);

	const state = saves?.view ?? { status: "loading" };
	if (state.status === "loading" || !saves) return <ViewerLoading />;
	if (state.status === "error") {
		return <ViewerFailure className="p-3" failure={inlineFailure(state.cause, t("filesPanel.readFailed"))} />;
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
	const saving = saves.saving;

	const applyText = (text: string): string => {
		if (sourceEditor.current) return sourceEditor.current.replace(text);
		saves.edit(toFileEol(text, saves.lineBreak));
		return saves.draft;
	};

	const callFormat = async (
		request: IpcFsFormatRequest,
		onSave: boolean,
	): Promise<Extract<IpcFsFormatResult, { ok: true }> | null> => {
		try {
			const result = await window.omp.fs.format(request, tabId);
			if (result.ok) return result;
			if (result.code === "untrusted" || result.code === "changed") {
				void inspect();
				setAskTrust(onSave ? "save" : "format");
			} else {
				toastError({ title: t(onSave ? "fileEditor.formatSkipped" : "fileEditor.formatFailed"), error: result });
			}
		} catch (cause) {
			toastError({ title: t("fileEditor.formatFailed"), error: cause });
		}
		return null;
	};

	const format = async (current: Formatter, onSave: boolean): Promise<string | null> => {
		const before = saves.draft;
		setFormatting(true);
		try {
			const result = await callFormat({ action: "format", path, digest: current.digest, content: before }, onSave);
			if (result?.action !== "format") return null;
			if (saves.draft !== before) {
				toast({ variant: "warning", message: t("fileEditor.formatStale") });
				return null;
			}
			if (!result.changed) return before;
			const next = applyText(result.content);
			if (!onSave) {
				toast({
					variant: "success",
					message: t("fileEditor.formatted", { formatter: result.formatter }),
					action: { label: t("fileEditor.undoFormat"), run: () => applyText(before) },
				});
			}
			return next;
		} finally {
			setFormatting(false);
		}
	};

	const saveNow = async () => {
		if (saving || formatting) return;
		if (formatter?.onSave && saves.dirty && !saves.conflict) {
			if (formatter.trusted) await format(formatter, true);
			else setAskTrust("save");
		}
		await saves.save();
	};

	const allow = async () => {
		if (!formatter) return;
		const then = askTrust;
		setAskTrust(null);
		if (!(await callFormat({ action: "trust", path, digest: formatter.digest }, false))) return;
		const allowed = { ...formatter, trusted: true };
		setFormatter(allowed);
		if (then === "format") void format(allowed, false);
	};

	const language: TextEditorLanguage =
		kind === "markdown" ? "markdown" : kind === "json" || kind === "notebook" ? "json" : "text";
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
			<div className="flex shrink-0 items-center gap-2 border-b border-(--sc-line) px-3 py-1.5">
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
						onClick={() =>
							!formatting
								? formatter.trusted
									? void format(formatter, false)
									: setAskTrust("format")
								: undefined
						}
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
				<EditorBanner compact onDismiss={() => setFormatConfigError(null)} variant="warning">
					{t("fileEditor.formatConfigBroken", { detail: formatConfigError })}
				</EditorBanner>
			)}
			{askTrust && formatter && (
				<EditorBanner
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
					wrapperProps={{ "data-format-trust": "" } as Record<string, string>}
				>
					{t("fileEditor.trustMessage")}
					<code className="mt-1 block break-all font-mono text-sc-xs" data-format-command>
						{formatter.command.join(" ")}
					</code>
				</EditorBanner>
			)}
			{saves.conflict && (
				<EditorBanner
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
				</EditorBanner>
			)}
			<div className={kind === "notebook" ? "min-h-0 flex-1" : "min-h-0 flex-1 p-2"}>
				{kind === "notebook" ? (
					<NotebookEditor
						fallback={<div className="h-full p-2">{text}</div>}
						generation={saves.generation}
						onChange={value => saves.edit(toFileEol(value, saves.lineBreak))}
						onSave={() => void saveNow()}
						path={path}
						tabId={tabId}
						text={saves.draft}
					/>
				) : markdown && view === "rich" ? (
					<Suspense fallback={<ViewerLoading />}>
						<RichMarkdownEditor
							ariaLabel={t("fileViewer.editorLabel", { name })}
							key={saves.generation}
							onChange={value => saves.edit(value)}
							onSave={() => void saveNow()}
							value={saves.draft}
						/>
					</Suspense>
				) : (
					text
				)}
			</div>
		</div>
	);
}
