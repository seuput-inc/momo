/**
 * Files panel: workspace file tree sourced via the dedicated `fs:list` /
 * `fs:read` main-process IPC (node:fs — cross-platform, works with no live
 * agent session), the in-drawer file viewer (panels/viewers), and @mention
 * insertion via the "omp:insert-mention" window event. Several rows can be
 * picked (⌘/Ctrl-click, Shift-click, the row menu's Select) and moved into a
 * folder by a drag or the folder's menu; the last moves undo (F02,
 * `files-selection.ts`).
 */

import {
	ArrowLeft,
	AtSign,
	Copy,
	Ellipsis,
	ExternalLink as ExternalLinkIcon,
	FilePlus,
	Folder,
	FolderInput,
	FolderOpen,
	FolderPlus,
	ListCollapse,
	ListFilter,
	Maximize2,
	Minimize2,
	Pencil,
	Pin,
	RefreshCw,
	SquareCheck,
	Trash2,
	Undo2,
	X,
} from "lucide-react";
import { Fragment, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { ipcErrorCode } from "../../../shared/ipc-error-codes";
import type { FsTreeEntry, IpcFsMoved, IpcFsMutateResult, IpcFsMutation } from "../../../shared/ipc-types";
import type { RpcGitChanges } from "../../../shared/rpc-types";
import { useCompactShell, useShellMode } from "../../hooks/use-shell-mode";
import { errorMessage } from "../../lib/error-detail";
import { FILE_DRAG_TYPE } from "../../lib/file-drag";
import { basename, copyText, formatBytes } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { isImeKeyEvent } from "../../lib/ime";
import { PLATFORM } from "../../lib/keymap";
import { lastRead, rememberRead } from "../../lib/last-read";
import { useRuntimeTabId, useSessionRuntime } from "../../stores/session-runtime-context";
import { useTabsStore } from "../../stores/tabs";
import { toast, toastError } from "../../stores/toast";
import { useUiStore } from "../../stores/ui";
import {
	Banner,
	Button,
	ConfirmDialog,
	ContextMenu,
	type ContextMenuAnchor,
	type ContextMenuItem,
	EmptyState,
	ErrorDetail,
	IconButton,
	MenuButton,
	SearchField,
	SegmentedChoice,
	SkeletonRows,
	Tabs,
	Tooltip,
	type TreeNode,
	TreeView,
} from "../common";
import { PathLink } from "../tools/media/PathLink";
import { FileContentSearch } from "./FileContentSearch";
import {
	type EntryId,
	entryPath,
	type FilesSelection,
	MoveHistory,
	type MoveStep,
	moveItems,
	moveOutcome,
	NO_SELECTION,
	selectionMode,
	updateSelection,
} from "./files-selection";
import { PanelToolbar } from "./PanelChrome";
import { EDITABLE_KINDS, FileEditor } from "./viewers/FileEditor";
import { FileIcon, FileViewer } from "./viewers/FileViewer";
import { viewerKind } from "./viewers/file-kind";
import { hasKeptDraft } from "./viewers/kept-drafts";
import type { FileInfo } from "./viewers/viewer-chrome";

const MAX_FILES = 2000;
const MAX_DEPTH = 8;
/** The tree's first visit: the shape of a few folders and files, bars of varied width. */
const FILES_SKELETON_WIDTHS = [46, 62, 54, 70, 38, 58, 50] as const;
/** A listing up to this long is also kept for the next run (a bigger one only for this run). */
const TREE_PERSIST_MAX = 1500;
/** Rows dragged onto a folder to move them: `{ tabId, ids }`, taken only by the same tab's tree. */
const FILES_MOVE_DRAG_TYPE = "application/x-momo-files-move";

/** The rows a move drag carries, when it came from this tab's tree. */
function readMoveDrag(data: string, tabId: string | null | undefined): EntryId[] | null {
	try {
		const value: unknown = JSON.parse(data);
		if (!value || typeof value !== "object" || !("ids" in value) || !Array.isArray(value.ids)) return null;
		if (!("tabId" in value) || (value.tabId ?? null) !== (tabId ?? null)) return null;
		const ids = value.ids.filter((id: unknown): id is string => typeof id === "string" && /^(file|dir):./.test(id));
		return ids.length > 0 ? ids : null;
	} catch {
		return null;
	}
}

interface Entry {
	kind: "file" | "dir";
	/** Workspace-relative POSIX path. */
	path: string;
	/** The entry's identity in the listing it was taken from (`FsTreeEntry.id`), where its computer gives one. */
	id?: string;
}
/** A name field: a new entry's in `parent`, or the rename of `entry`, held to the identity it was opened with. */
type Editing = { op: "createFile" | "createFolder"; parent: string } | { op: "rename"; entry: Entry };

/** `editing` still has its row: the renamed entry, or the folder a new entry goes into. */
function editingListed(editing: Editing, ids: Map<EntryId, string | undefined>): boolean {
	if (editing.op === "rename") return stillListed(editing.entry, ids);
	return editing.parent === "" || ids.has(`dir:${editing.parent}`);
}

/** A git status letter on a tree row: Modified, Added, Deleted, Renamed, Untracked, Conflicted. */
export type GitMark = "M" | "A" | "D" | "R" | "U" | "C";
const GIT_MARK_STYLE: Record<GitMark, { color: string; label: string }> = {
	M: { color: "text-(--sc-warning)", label: "filesPanel.git.modified" },
	A: { color: "text-(--sc-success)", label: "filesPanel.git.added" },
	D: { color: "text-(--sc-danger)", label: "filesPanel.git.deleted" },
	R: { color: "text-(--sc-info)", label: "filesPanel.git.renamed" },
	U: { color: "text-(--sc-success)", label: "filesPanel.git.untracked" },
	C: { color: "text-(--sc-danger)", label: "filesPanel.git.conflicted" },
};
export interface GitDecorations {
	/** Workspace-relative file path → its mark. */
	files: Map<string, GitMark>;
	/** Folders holding a changed file somewhere below. */
	dirs: Set<string>;
}
const NO_GIT: GitDecorations = { files: new Map(), dirs: new Set() };

/** The tree's view of `get_git_changes`: paths re-rooted from the checkout to the tab's folder (C39). */
export function gitDecorations(changes: RpcGitChanges, cwd: string): GitDecorations {
	const root = (changes.root ?? "").replace(/\\/g, "/").replace(/\/+$/, "");
	const base = cwd.replace(/\\/g, "/").replace(/\/+$/, "");
	if (!changes.isRepo || !root || (base !== root && !base.startsWith(`${root}/`))) return NO_GIT;
	const prefix = base === root ? "" : `${base.slice(root.length + 1)}/`;
	const result: GitDecorations = { files: new Map(), dirs: new Set() };
	for (const file of changes.files) {
		if (!file.path.startsWith(prefix)) continue;
		const path = file.path.slice(prefix.length);
		const [x, y] = file.status;
		const code = y !== " " ? y : x;
		const mark: GitMark =
			file.status === "??"
				? "U"
				: x === "U" || y === "U" || file.status === "AA" || file.status === "DD"
					? "C"
					: code === "A" || code === "D" || code === "R"
						? code
						: code === "C"
							? "A"
							: "M";
		result.files.set(path, mark);
		const segments = path.split("/");
		for (let index = 1; index < segments.length; index++) result.dirs.add(segments.slice(0, index).join("/"));
	}
	return result;
}

/** Inline name field for a new or renamed entry: Enter or leaving it commits a changed name, Escape cancels. */
function EntryNameField({
	initial,
	label,
	onSubmit,
	onCancel,
}: {
	initial: string;
	label: string;
	onSubmit: (name: string) => void;
	onCancel: () => void;
}) {
	const ref = useRef<HTMLInputElement>(null);
	const done = useRef(false);
	/** Blur commits only once the field held focus, so a menu handing focus back while closing never cancels it. */
	const focused = useRef(false);
	useEffect(() => {
		// A closing menu restores focus to its trigger in the same commit; take it back on the next frame.
		const frame = requestAnimationFrame(() => {
			const input = ref.current;
			// The person already took the field (clicked into it, selected, typed) before this frame came, which a slow
			// machine allows: their caret and text stand. Selecting the base name then replaced "made" in a selection
			// they had made of the whole name, and "renamed.ts" became "renamed.ts.ts".
			if (!input || focused.current) return;
			input.focus();
			// The base name is selected, so typing keeps the extension (mixdog's explorer does the same).
			const dot = initial.lastIndexOf(".");
			input.setSelectionRange(0, dot > 0 ? dot : initial.length);
		});
		return () => cancelAnimationFrame(frame);
	}, [initial]);
	const finish = (submit: boolean) => {
		if (done.current) return;
		done.current = true;
		const value = ref.current?.value.trim() ?? "";
		if (submit && value && value !== initial) onSubmit(value);
		else onCancel();
	};
	return (
		<input
			ref={ref}
			aria-label={label}
			defaultValue={initial}
			spellCheck={false}
			autoCapitalize="none"
			className="h-(--sc-control-xs,1.5rem) w-full min-w-0 rounded-(--sc-radius-sm) border border-(--sc-line-strong) bg-(--sc-surface-input) px-1.5 text-sc-sm text-(--sc-text) focus-visible:outline-(length:--sc-focus-width) focus-visible:outline-(--sc-focus-ring)"
			data-files-name-field
			onFocus={() => {
				focused.current = true;
			}}
			onBlur={() => {
				if (focused.current) finish(true);
			}}
			onClick={event => event.stopPropagation()}
			onKeyDown={event => {
				if (isImeKeyEvent(event)) return;
				if (event.key === "Enter") {
					event.preventDefault();
					finish(true);
				} else if (event.key === "Escape") {
					event.preventDefault();
					event.stopPropagation();
					finish(false);
				}
			}}
		/>
	);
}

/** The tree's rows in order (folders open as `expanded` says). */
function visibleIds(entries: FsTreeEntry[], expanded: ReadonlySet<string>, out: EntryId[] = []): EntryId[] {
	for (const entry of entries) {
		const id = `${entry.kind}:${entry.path}`;
		out.push(id);
		if (entry.kind === "dir" && expanded.has(id)) visibleIds(entry.children ?? [], expanded, out);
	}
	return out;
}

/**
 * The rows the panel shows, in order: the filter's matches while one is typed, else the tree. What a Shift-click
 * ranges over, so a file the filter hides is never picked (the release review of F02, blocker 1).
 */
function shownIds(tree: FsTreeEntry[], query: string, expanded: ReadonlySet<string>): EntryId[] {
	return query.trim()
		? searchFiles(tree, query).map(entry => `${entry.kind}:${entry.path}`)
		: visibleIds(tree, expanded);
}

/** The tree row a drag is over, if any. */
function dropRow(target: EventTarget | null): Element | null {
	return target instanceof Element ? target.closest("[data-tree-id]") : null;
}

/** Marks `row` as where a drop would land (and nothing else in `tree`). */
function markDrop(tree: Element, row: Element | null): void {
	for (const marked of tree.querySelectorAll("[data-tree-drop]"))
		if (marked !== row) marked.removeAttribute("data-tree-drop");
	row?.setAttribute("data-tree-drop", "");
}

/** Each move's toast key, unique in this page however often the panel mounts (blocker 4 of the F02 release review). */
let moveToastSeq = 0;

/**
 * Each mounted panel's ear for entries a move, an undo, a rename or a trash took away, with the folder it shows and,
 * once the change landed, the panel that made it.
 */
const goneListeners = new Set<(scope: string, paths: string[], landed: object | null) => void>();

/** The project folder on its computer a panel shows; a move names the one it started in. */
function filesScope(device: string | undefined, cwd: string): string {
	return `${device ?? ""}|${cwd.replace(/\\/g, "/").replace(/\/+$/, "")}`;
}

/**
 * Tells every mounted panel showing `scope` that `paths` (and what is inside them) are gone from where they were: the
 * one there now, which may have mounted again after the change began (a toast's Undo outlives its panel), lets go of
 * them (blocker 1 of the F02 delta review 2). `landed`, the panel whose change landed: every other one reads its tree
 * again, so a row that left never stays to be clicked (blocker 2 of delta review 3).
 */
function announceGone(scope: string, paths: string[], landed: object | null = null): void {
	if (paths.length === 0) return;
	for (const listener of goneListeners) listener(scope, paths, landed);
}

/** Every row of `entries` by its id, with the entry's identity where its computer gives one (`FsTreeEntry.id`). */
function identities(
	entries: FsTreeEntry[],
	out = new Map<EntryId, string | undefined>(),
): Map<EntryId, string | undefined> {
	for (const entry of entries) {
		out.set(`${entry.kind}:${entry.path}`, entry.id);
		if (entry.children) identities(entry.children, out);
	}
	return out;
}

/** How long to wait before asking again what became of a move whose answer was lost; the last one repeats. */
const MOVE_ASK_DELAYS_MS = [1_000, 2_000, 4_000, 8_000, 15_000];
/** When to stop asking: inside the time the host keeps a move's answer (`MOVE_RESULT_KEEP_MS`, 10 minutes). */
const MOVE_ASK_FOR_MS = 9 * 60_000;

/**
 * A move whose answer was lost (a paired host's link dropped or the request timed out, or a phone page's socket
 * closed): the host is asked by the move's `opId` what it did, at once and then again while it still runs or cannot
 * be reached. Its answer is the move's own, identities included, so the undo stays exact; a move the host never
 * received is `operation_unknown`, and the host then refuses it for good. Null when no answer came within
 * `MOVE_ASK_FOR_MS` (blocker 6 of the F02 release review).
 */
async function moveAfterLostAnswer(opId: string, tabId: string | undefined): Promise<IpcFsMutateResult | null> {
	let waited = 0;
	for (let attempt = 0; ; attempt++) {
		const answer = await window.omp.fs.mutate({ op: "moveResult", opId }, tabId).catch(() => null);
		if (answer && !answer.uncertain && answer.code !== "operation_pending") return answer;
		if (waited >= MOVE_ASK_FOR_MS) return null;
		const delay = MOVE_ASK_DELAYS_MS[Math.min(attempt, MOVE_ASK_DELAYS_MS.length - 1)];
		waited += delay;
		await new Promise(resolve => setTimeout(resolve, delay));
	}
}

/** `entry` is still the one listed at its path: there, with the identity it was taken with. */
function stillListed(entry: Entry, ids: Map<EntryId, string | undefined>): boolean {
	const key: EntryId = `${entry.kind}:${entry.path}`;
	return ids.has(key) && ids.get(key) === entry.id;
}

/** `path` is `folder` or lies inside it (workspace-relative, `/`-separated). */
function isWithin(path: string, folder: string): boolean {
	return path === folder || path.startsWith(`${folder}/`);
}

function parentFolder(path: string): string {
	return path.includes("/") ? path.slice(0, path.lastIndexOf("/")) : "";
}

function countFiles(entries: FsTreeEntry[]): number {
	let count = 0;
	for (const entry of entries) {
		if (entry.kind === "file") count++;
		else if (entry.children) count += countFiles(entry.children);
	}
	return count;
}

/** Search the bounded tree already loaded from the workspace; preserve full paths. */
export function searchFiles(entries: FsTreeEntry[], query: string): FsTreeEntry[] {
	const needle = query.trim().toLocaleLowerCase();
	return entries.flatMap(entry =>
		entry.kind === "file"
			? entry.path.toLocaleLowerCase().includes(needle)
				? [entry]
				: []
			: searchFiles(entry.children ?? [], query),
	);
}

/**
 * `path` as a workspace-relative POSIX path ("" for the root itself), or null
 * when it lies outside `cwd`. Accepts tab-relative (`./src/`), absolute and
 * Windows-separated forms.
 */
export function workspaceRelativePath(path: string, cwd: string): string | null {
	const clean = (value: string) => value.replaceAll("\\", "/").replace(/\/+$/, "");
	const target = clean(path);
	const root = clean(cwd);
	const absolute = target.startsWith("/") || /^[A-Za-z]:\//.test(target);
	if (!absolute) return target.replace(/^(\.\/)+/, "").replace(/^\.$/, "");
	if (!root) return null;
	if (target === root) return "";
	return target.startsWith(`${root}/`) ? target.slice(root.length + 1) : null;
}

/** Files whose default app runs them as programs; opening one outside the viewer asks first (C44). */
const EXECUTABLE =
	/\.(app|bat|cmd|com|command|cpl|exe|jar|js|jse|lnk|msc|msi|pif|pkg|ps1|scpt|scr|sh|tool|url|vbe|vbs|workflow|wsf)$/i;
/** How often an open file is checked for changes on disk while the window is visible. */
const DISK_WATCH_MS = 2000;

/**
 * Keyed by path in FilesPanel: a new file starts with fresh header info and views. `keepArm` holds the
 * path a tree click just opened; the second press of that double-click lands here (the viewer replaced
 * the tree under the pointer) and keeps the tab (D29).
 */
function FilePreview({
	path,
	tabId,
	keepArm,
}: {
	path: string;
	tabId: string | undefined;
	keepArm: { current: string | null };
}) {
	const t = useT();
	const remote = useTabsStore(s => Boolean(s.tabs.find(tab => tab.id === tabId)?.device));
	const closeFilePreview = useUiStore(s => s.closeFilePreview);
	const expanded = useUiStore(s => s.filePreviewExpanded);
	const toggleExpanded = useUiStore(s => s.toggleFilePreviewExpanded);
	const compact = useCompactShell();
	// The panel docks wherever the shell is no phone, so Expand is offered there; Restore stays while expanded.
	const expandable = useShellMode() !== "phone" || expanded;
	const line = useUiStore(s => s.filePreviewLine);
	const fileTabs = useUiStore(s => s.fileTabs);
	const openFilePreview = useUiStore(s => s.openFilePreview);
	const keepFileOpen = useUiStore(s => s.keepFileOpen);
	const closeFileTab = useUiStore(s => s.closeFileTab);
	const isPreviewTab = fileTabs.some(tab => tab.path === path && tab.preview);
	const [info, setInfo] = useState<FileInfo | null>(null);
	/** Bumped when the file changes on disk; remounts the view so it reads again. */
	const [revision, setRevision] = useState(0);
	const [gone, setGone] = useState(false);
	const [confirmRun, setConfirmRun] = useState(false);
	// A draft an earlier page kept for this file (a conflict or a failed save when it went) opens in the editor,
	// which brings it back with its conflict, and keeps the file's tab as editing does (B2).
	const [keptOnOpen] = useState(() => {
		const tab = useTabsStore.getState().tabs.find(entry => entry.id === tabId);
		return EDITABLE_KINDS[viewerKind(path)] === true && hasKeptDraft(tab?.device, tab?.cwd ?? "", path);
	});
	const [editing, setEditing] = useState(keptOnOpen);
	useEffect(() => {
		if (keptOnOpen) keepFileOpen(path);
	}, [keptOnOpen, keepFileOpen, path]);
	const [dirty, setDirty] = useState(false);
	/** Set by "Discard" just before the editor goes, so it closes without writing its draft. */
	const discarded = useRef(false);
	/** What waits for "Discard" while the editor holds unsaved changes. */
	const [pendingLeave, setPendingLeave] = useState<(() => void) | null>(null);
	/** Another file (a link, Quick Open, search hit) waiting for "Discard"; the store held it back. */
	const pendingSwitch = useUiStore(s => s.pendingFileSwitch !== null);
	const setFileEditDirty = useUiStore(s => s.setFileEditDirty);
	const resolveFileSwitch = useUiStore(s => s.resolveFileSwitch);
	/** The file's last known modification time; a save sets it, so its own write is no outside change. */
	const stampRef = useRef<number | null>(null);
	const kind = viewerKind(path);

	// C18: a change on disk reloads the view (the editor decides for itself); a vanished file says so.
	useEffect(() => {
		let active = true;
		stampRef.current = null;
		const check = async () => {
			if (document.hidden) return;
			try {
				const result = await window.omp.fs.stat(path, tabId);
				if (!active) return;
				if (!result.ok) {
					if (result.code === "file_not_found") setGone(true);
					return;
				}
				setGone(false);
				if (stampRef.current !== null && result.mtimeMs !== stampRef.current) setRevision(value => value + 1);
				stampRef.current = result.mtimeMs;
			} catch {
				// A failed check keeps the view as it is; the next tick tries again.
			}
		};
		void check();
		const timer = window.setInterval(() => void check(), DISK_WATCH_MS);
		return () => {
			active = false;
			window.clearInterval(timer);
		};
	}, [path, tabId]);

	// Unsaved edits hold back a switch to another file until the user answers (store `pendingFileSwitch`).
	useEffect(() => setFileEditDirty(editing && dirty), [editing, dirty, setFileEditDirty]);
	useEffect(
		() => () => {
			setFileEditDirty(false);
			resolveFileSwitch(false);
		},
		[setFileEditDirty, resolveFileSwitch],
	);

	/** Runs `action` now, or after the user agrees to drop unsaved edits. */
	const leaveEditor = (action: () => void) => {
		if (editing && dirty) setPendingLeave(() => action);
		else action();
	};
	const onSaved = useCallback((mtimeMs: number, size: number) => {
		stampRef.current = mtimeMs;
		setInfo(previous => ({ ...previous, size }));
	}, []);
	const onDirtyChange = useCallback((value: boolean) => setDirty(value), []);

	const insertMention = () => {
		window.dispatchEvent(new CustomEvent("omp:insert-mention", { detail: { path, tabId } }));
		leaveEditor(closeFilePreview);
	};
	const runExternal = async () => {
		setConfirmRun(false);
		try {
			const result = await window.omp.system.openPath(path, tabId);
			if (!result.ok) toastError({ title: t("tools.path.openFailed"), error: result });
		} catch (cause) {
			toastError({ title: t("tools.path.openFailed"), error: cause });
		}
	};

	const kindLabel = t(`fileViewer.kind.${kind}`);
	return (
		<div
			className="omp-slide-in-right flex h-full min-h-0 min-w-0 flex-col"
			onMouseDownCapture={event => {
				if (keepArm.current === path && event.detail >= 2) keepFileOpen(path);
				keepArm.current = null;
			}}
		>
			{fileTabs.length > 1 && (
				<div className="flex min-w-0 shrink-0 items-center border-b border-(--sc-line) px-2 py-1">
					<Tabs
						activeId={path}
						ariaLabel={t("filesPanel.tabs")}
						className="min-w-0 flex-1"
						compact
						data-file-tabs
						onChange={id => {
							if (id !== path) openFilePreview(id);
						}}
						tabs={fileTabs.map(tab => {
							const name = tab.path.split("/").pop() ?? tab.path;
							return {
								id: tab.path,
								label: name,
								leading: <FileIcon className="size-(--sc-icon-sm) shrink-0" path={tab.path} />,
								tooltip: tab.preview ? `${tab.path} — ${t("filesPanel.previewTab")}` : tab.path,
								attrs: { "data-file-tab": tab.path, "data-preview-file-tab": tab.preview ? "" : undefined },
								className: tab.preview ? "max-w-48 min-w-24 italic" : "max-w-48 min-w-24",
								onDoubleClick: () => keepFileOpen(tab.path),
								onClose: () => closeFileTab(tab.path),
								closeLabel: t("filesPanel.closeTab", { name }),
							};
						})}
						variant="pills"
					/>
				</div>
			)}
			<div className="min-h-(--sc-control-md) shrink-0 border-b border-(--sc-line) px-2.5 py-1.5">
				<div className="flex min-w-0 items-center gap-2" data-file-viewer-head>
					<IconButton
						icon={<ArrowLeft />}
						label={t("filesPanel.back")}
						onClick={() => leaveEditor(closeFilePreview)}
						size="sm"
					/>
					<FileIcon className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-subtle)" path={path} />
					{/* The head names the file; the line under it, the panel's full width, says its folder, kind and
					    size, wrapping at the folder's slashes: the path is shown once and never clipped. */}
					<span
						className={`min-w-0 flex-1 text-sc-sm [overflow-wrap:anywhere] ${isPreviewTab ? "italic" : ""}`}
						data-file-preview-title
						title={isPreviewTab ? `${path} — ${t("filesPanel.previewTab")}` : path}
					>
						{path.slice(path.lastIndexOf("/") + 1)}
					</span>
					<div className="flex shrink-0 items-center gap-0.5">
						{isPreviewTab && (
							<IconButton
								icon={<Pin />}
								label={t("filesPanel.keepOpen")}
								onClick={() => keepFileOpen(path)}
								size="sm"
							/>
						)}
						{/* A paired host's file: this computer's apps can't open it there (viewer-chrome.tsx). */}
						{remote ? null : EXECUTABLE.test(path) ? (
							<IconButton
								icon={<ExternalLinkIcon />}
								label={t("filesPanel.openExternal")}
								onClick={() => setConfirmRun(true)}
								size="sm"
							/>
						) : (
							<PathLink
								path={path}
								className="inline-flex size-(--sc-control-sm) shrink-0 items-center justify-center rounded-(--sc-radius-md) text-(--sc-text-muted) hover:bg-(--sc-hover) focus-visible:outline-(length:--sc-focus-width) focus-visible:outline-(--sc-focus-ring)"
							>
								<ExternalLinkIcon className="size-(--sc-icon-sm)" />
								<span className="sr-only">{t("filesPanel.openExternal")}</span>
							</PathLink>
						)}
						{EDITABLE_KINDS[kind] && (
							<IconButton
								icon={<Pencil />}
								label={t("fileViewer.edit")}
								onClick={() => {
									if (editing) leaveEditor(() => setEditing(false));
									else {
										// Editing a file keeps its tab: the next file opened never replaces work in progress.
										keepFileOpen(path);
										// A new edit: an earlier Discard does not drop this one's draft.
										discarded.current = false;
										setEditing(true);
									}
								}}
								pressed={editing}
								size="sm"
							/>
						)}
						<IconButton
							icon={<AtSign />}
							label={t("filesPanel.insertMention")}
							onClick={insertMention}
							size="sm"
						/>
						{expandable && (
							<IconButton
								icon={expanded ? <Minimize2 /> : <Maximize2 />}
								label={t(expanded ? "fileViewer.collapse" : "fileViewer.expand")}
								onClick={toggleExpanded}
								pressed={expanded}
								size="sm"
							/>
						)}
					</div>
				</div>
				<div className="flex min-w-0 flex-wrap items-baseline gap-x-2 ps-9 text-sc-xs text-(--sc-text-subtle)">
					{path.includes("/") && (
						<span className="min-w-0 text-sc-sm [overflow-wrap:anywhere]" data-file-folder>
							{path
								.slice(0, path.lastIndexOf("/"))
								.split("/")
								.map((part, index) => (
									<Fragment key={index}>
										{part}/<wbr />
									</Fragment>
								))}
						</span>
					)}
					<span className="whitespace-nowrap tabular-nums" data-file-meta title={info?.mime}>
						{info ? `${kindLabel} · ${formatBytes(info.size)}` : kindLabel}
					</span>
				</div>
			</div>
			{gone && (
				<div className="shrink-0 px-3 pt-2">
					<Banner live variant="warning">
						{t("filesPanel.gone")}
					</Banner>
				</div>
			)}
			<div className="min-h-0 flex-1 bg-(--sc-surface-sidebar)">
				{editing ? (
					<FileEditor
						autosaveHeld={pendingLeave !== null || pendingSwitch}
						discarded={discarded}
						diskRevision={revision}
						kind={kind}
						onDirtyChange={onDirtyChange}
						onSaved={onSaved}
						path={path}
						tabId={tabId}
					/>
				) : (
					<FileViewer key={revision} line={line ?? undefined} onInfo={setInfo} path={path} tabId={tabId} />
				)}
			</div>
			<ConfirmDialog
				open={confirmRun}
				title={t("filesPanel.runTitle")}
				consequence={t("filesPanel.runMessage", { name: path.split("/").pop() ?? path })}
				confirmLabel={t("filesPanel.runConfirm")}
				onConfirm={() => void runExternal()}
				onCancel={() => setConfirmRun(false)}
			/>
			<ConfirmDialog
				open={pendingLeave !== null || pendingSwitch}
				title={t("fileViewer.discardTitle")}
				consequence={t("fileViewer.discardMessage", { name: path.split("/").pop() ?? path })}
				confirmLabel={t("fileViewer.discard")}
				onConfirm={() => {
					const action = pendingLeave;
					discarded.current = true;
					setPendingLeave(null);
					setDirty(false);
					setEditing(false);
					action?.();
					resolveFileSwitch(true);
				}}
				onCancel={() => {
					setPendingLeave(null);
					resolveFileSwitch(false);
				}}
			/>
		</div>
	);
}

export function FilesPanel() {
	const t = useT();
	const tabId = useRuntimeTabId();
	const filePreviewPath = useUiStore(s => s.filePreviewPath);
	const openFilePreview = useUiStore(s => s.openFilePreview);
	const revealPath = useUiStore(s => s.filesRevealPath);
	const searchSeq = useUiStore(s => s.filesSearchSeq);
	/** The body searches file contents instead of showing the tree. */
	const [contentSearch, setContentSearch] = useState(searchSeq > 0);
	useEffect(() => {
		if (searchSeq > 0) setContentSearch(true);
	}, [searchSeq]);
	const cwd = useTabsStore(s => s.tabs.find(tab => tab.id === tabId)?.cwd ?? "");
	const listVersion = useRef(0);
	const [query, setQuery] = useState("");
	const device = useTabsStore(s => s.tabs.find(tab => tab.id === tabId)?.device);
	const filterKey = `files:filters:${cwd}`;
	const [choice, setChoice] = useState<{
		device?: string;
		cwd: string;
		hideDotfiles: boolean;
		showIgnored: boolean;
	}>();
	const { hideDotfiles = false, showIgnored = false } =
		(choice?.cwd === cwd && choice.device === device ? choice : lastRead<typeof choice>(device, filterKey)) ?? {};
	const changeFilters = (hideDotfiles: boolean, showIgnored: boolean) => {
		const next = { device, cwd, hideDotfiles, showIgnored };
		rememberRead(device, filterKey, next);
		setChoice(next);
	};
	const treeKey = `files:tree:${Number(hideDotfiles)}:${Number(showIgnored)}:${cwd}`;
	// The listing of this folder seen last time paints at the first frame; the read below replaces it in place.
	const [tree, setTree] = useState<FsTreeEntry[]>(() => lastRead<FsTreeEntry[]>(device, treeKey) ?? []);
	const [loading, setLoading] = useState(true);
	const [truncated, setTruncated] = useState(false);
	/** The failed list result or thrown cause; null when the tree loaded. */
	const [error, setError] = useState<unknown>(null);
	const [expanded, setExpanded] = useState<Set<string>>(new Set());
	/** Folder a reply's link revealed (or the last folder clicked); marked in the tree. */
	const [selectedId, setSelectedId] = useState<string | null>(null);
	const runtime = useSessionRuntime();
	const remote = useTabsStore(s => Boolean(s.tabs.find(tab => tab.id === tabId)?.device));
	const [git, setGit] = useState<GitDecorations>(NO_GIT);
	const [editing, setEditing] = useState<Editing | null>(null);
	const [menu, setMenu] = useState<{ anchor: ContextMenuAnchor; entry: Entry } | null>(null);
	/** Entries waiting for the Move to Trash confirm: one row, or the picked ones. */
	const [trashing, setTrashing] = useState<Entry[] | null>(null);
	/** Rows picked together (F02); a plain click leaves them. */
	const [selection, setSelection] = useState<FilesSelection>(NO_SELECTION);
	const history = useRef(new MoveHistory());
	/** Re-renders when the undo history changes (it lives in the ref). */
	const [undoSteps, setUndoSteps] = useState(0);
	const [moving, setMoving] = useState(false);
	/** This mounted panel, as `announceGone` names the one whose change landed. */
	const self = useRef({}).current;
	/** The shown tree's rows with their identities, which the next listing is held against. */
	const listed = useRef(new Map<EntryId, string | undefined>());

	/** Keeps the Trash confirm's entries that `keep` holds, and closes it once none is left. */
	const keepTrashing = useCallback((keep: (entry: Entry) => boolean) => {
		setTrashing(current => {
			if (!current) return current;
			const kept = current.filter(keep);
			if (kept.length === current.length) return current;
			return kept.length > 0 ? kept : null;
		});
	}, []);

	/**
	 * Drops every picked row, the anchor, the clicked row, the Trash confirm's entries, the open row menu and the name
	 * field whose row `gone` names: none of them may act on another entry made later at its path (the F02 delta review
	 * 5).
	 */
	const dropWhere = useCallback(
		(gone: (id: EntryId) => boolean) => {
			keepTrashing(entry => !gone(`${entry.kind}:${entry.path}`));
			setMenu(current => (current && gone(`${current.entry.kind}:${current.entry.path}`) ? null : current));
			setEditing(current => {
				if (current?.op === "rename") return gone(`${current.entry.kind}:${current.entry.path}`) ? null : current;
				return current?.parent && gone(`dir:${current.parent}`) ? null : current;
			});
			setSelection(current => {
				const picked = new Set([...current.picked].filter(id => !gone(id)));
				const anchor = current.anchor && picked.has(current.anchor) ? current.anchor : null;
				if (picked.size === current.picked.size && anchor === current.anchor) return current;
				return { picked, anchor };
			});
			setSelectedId(current => (current && gone(current) ? null : current));
		},
		[keepTrashing],
	);

	const loadGit = useCallback(async () => {
		if (!runtime) return;
		try {
			const response = await runtime.command({ type: "get_git_changes" });
			setGit(response.success ? gitDecorations(response.data as RpcGitChanges, cwd) : NO_GIT);
		} catch {
			setGit(NO_GIT);
		}
	}, [runtime, cwd]);
	/** A failed read shows no rows: nothing taken from the ones shown before may act on what is there now. */
	const forgetRows = useCallback(() => {
		listed.current = new Map();
		dropWhere(() => true);
		setEditing(null);
		setTree([]);
		setTruncated(false);
	}, [dropWhere]);
	const load = useCallback(async () => {
		const version = ++listVersion.current;
		setLoading(true);
		setError(null);
		try {
			const result = await window.omp.fs.list(undefined, MAX_DEPTH, MAX_FILES, tabId ?? undefined, {
				hideDotfiles,
				showIgnored,
			});
			if (version !== listVersion.current) return;
			if (!result.ok) {
				setError(result);
				forgetRows();
				return;
			}
			// A row that left the folder, or whose path now holds another entry (made since by another window, another
			// app, a paired device), is never still selected or picked: the next pick or Trash would take the other one
			// (blocker 1 of the F02 delta review 3).
			const before = listed.current;
			const after = identities(result.entries);
			listed.current = after;
			dropWhere(id => {
				if (!after.has(id)) return true;
				const was = before.get(id);
				const now = after.get(id);
				return was !== undefined && now !== undefined && was !== now;
			});
			// An open Trash confirm holds to the entries it was opened for: one that left or was replaced at its path
			// leaves it (blocker 1 of the F02 delta review 4).
			keepTrashing(entry => stillListed(entry, after));
			setMenu(current => (current && !stillListed(current.entry, after) ? null : current));
			setEditing(current => (current && !editingListed(current, after) ? null : current));
			setTree(result.entries);
			setTruncated(result.truncated);
			rememberRead(device, treeKey, result.entries, !showIgnored && result.entries.length <= TREE_PERSIST_MAX);
		} catch (err) {
			if (version !== listVersion.current) return;
			setError(err);
			forgetRows();
		} finally {
			if (version === listVersion.current) setLoading(false);
		}
	}, [tabId, device, treeKey, hideDotfiles, showIgnored, dropWhere, keepTrashing, forgetRows]);

	useEffect(() => {
		const shown = lastRead<FsTreeEntry[]>(device, treeKey) ?? [];
		listed.current = identities(shown);
		setTree(shown);
		setExpanded(new Set());
		setSelectedId(null);
		setSelection(NO_SELECTION);
		setEditing(null);
		setTrashing(null);
		setMenu(null);
		void load();
		return () => {
			listVersion.current++;
		};
	}, [load, device, treeKey]);

	useEffect(() => {
		setGit(NO_GIT);
		void loadGit();
	}, [loadGit]);

	// The undo history belongs to one project folder on one computer.
	// biome-ignore lint/correctness/useExhaustiveDependencies: a new tab, folder or computer starts a new history.
	useEffect(() => {
		// A new history, not a cleared one: a move or undo still on its way records into the one it started with.
		history.current = new MoveHistory();
		setUndoSteps(0);
	}, [tabId, cwd, device]);

	const refresh = () => {
		void load();
		void loadGit();
	};

	/** Expand every folder above `path` (and `path` itself when `self`). */
	const expandTo = (path: string, self: boolean) => {
		const segments = path.split("/").filter(Boolean);
		const count = self ? segments.length : segments.length - 1;
		const ids = segments.slice(0, count).map((_, index) => `dir:${segments.slice(0, index + 1).join("/")}`);
		setExpanded(prev => new Set([...prev, ...ids]));
	};

	/**
	 * Lets go of `paths` and what is inside them, the clicked row and the picked ones: once moved, renamed or trashed,
	 * an entry made later with one of their names is another one, never still selected or picked (blocker 3 of the
	 * F02 release review; B1 and B2 of its delta review). Reached through `announceGone`, so the panel mounted when the
	 * change lands lets go too.
	 */
	const letGo = useCallback(
		(paths: string[]) => dropWhere(id => paths.some(path => isWithin(entryPath(id), path))),
		[dropWhere],
	);
	const scope = filesScope(device, cwd);
	useEffect(() => {
		const reload = () => {
			void load();
			void loadGit();
		};
		// This page's panels: one whose change landed in another panel (the one a toast's Undo outlived) reads its tree
		// again (blocker 2 of the F02 delta review 3).
		const listener = (from: string, paths: string[], landed: object | null) => {
			if (from !== scope) return;
			letGo(paths);
			if (landed && landed !== self) reload();
		};
		goneListeners.add(listener);
		// Another window's or page's write in this folder (blocker 1 of delta review 3).
		const stop = window.omp.fs.onChanged(change => {
			if (filesScope(change.device, change.cwd) !== scope) return;
			letGo(change.gone);
			reload();
		});
		return () => {
			goneListeners.delete(listener);
			stop();
		};
	}, [scope, letGo, load, loadGit, self]);
	const mutate = async (mutation: IpcFsMutation) => {
		const from = scope;
		setEditing(null);
		// Whatever the answer, the old name may be gone now.
		if (mutation.op === "rename") announceGone(from, [mutation.path]);
		try {
			const result = await window.omp.fs.mutate(mutation, tabId ?? undefined);
			if (!result.ok || !result.path) {
				toastError({ title: t("filesPanel.changeFailed"), error: result });
				return;
			}
			// Again once it landed: the row may have been clicked while it was on its way (blocker 2 of delta review 2).
			if (mutation.op === "rename" || mutation.op === "trash") announceGone(from, [mutation.path], self);
			await load();
			void loadGit();
			if (mutation.op === "trash") {
				setSelectedId(null);
				return;
			}
			expandTo(result.path, false);
			// A renamed row is not selected: the next ⌘-click would pick it along with the clicked one (blocker 3 of
			// delta review 2).
			if (mutation.op === "rename") return;
			setSelectedId(`${mutation.op === "createFolder" ? "dir" : "file"}:${result.path}`);
		} catch (cause) {
			toastError({ title: t("filesPanel.changeFailed"), error: cause });
		}
	};
	/** One toast for the entries a move, an undo or a trash left where they were. */
	const reportStayed = (failed: IpcFsMoved[], title: string) => {
		if (failed.length === 0) return;
		const names = failed.map(item => item.path).join(", ");
		toastError({ title, error: { ...failed[0], error: `${names}: ${failed[0].error ?? ""}` } });
	};
	const refreshAfterMove = async () => {
		await load();
		void loadGit();
	};
	/**
	 * Move `ids` into `folder` ("" the project folder); what moved goes on the undo history of the tab and project the
	 * move started in (the review of 1 Dec 2026: an answer after a switch never reaches another project's history).
	 */
	const moveTo = async (ids: Iterable<EntryId>, folder: string) => {
		const items = moveItems(ids, folder);
		if (items.length === 0 || moving) return;
		const owner = { history: history.current, tabId: tabId ?? undefined, scope, panel: self };
		const current = () => owner.history === history.current;
		setMoving(true);
		// The picked rows and the clicked one inside what moves are let go at once: whatever the answer, they may be
		// elsewhere now (blocker 3; B1 of the delta review).
		setSelection(NO_SELECTION);
		announceGone(
			owner.scope,
			items.map(item => item.path),
		);
		try {
			const opId = crypto.randomUUID();
			let result: IpcFsMutateResult | null = await window.omp.fs
				.mutate({ op: "move", items, opId }, owner.tabId)
				.catch((): IpcFsMutateResult => ({ ok: false, uncertain: true }));
			// The answer was lost, not refused: the host may have moved them, so its own answer is asked for.
			if (result.uncertain) result = await moveAfterLostAnswer(opId, owner.tabId);
			if (!result) {
				toast({ variant: "warning", message: t("filesPanel.moveUnconfirmed") });
				return;
			}
			if (!result.ok) {
				toastError({ title: t("filesPanel.moveFailed"), error: result });
				return;
			}
			const { moved, failed } = moveOutcome(result);
			// Again for what moved: a row clicked while the move was on its way (blocker 2 of delta review 2).
			announceGone(
				owner.scope,
				moved.map(item => item.from),
				owner.panel,
			);
			const step = owner.history.record(moved);
			if (!current()) return;
			setUndoSteps(owner.history.size);
			if (folder) expandTo(folder, true);
			reportStayed(failed, t("filesPanel.moveFailed"));
			// The toast's Undo undoes this move, not whichever is newest when it is pressed, and two such toasts never merge.
			if (step && failed.length === 0)
				toast({
					variant: "success",
					message: t("filesPanel.moved", { count: moved.length }),
					action: {
						key: `files-move-${++moveToastSeq}`,
						label: t("filesPanel.undoMove"),
						run: () => void undoMove(owner, step),
					},
				});
		} finally {
			setMoving(false);
			if (current()) await refreshAfterMove();
		}
	};
	const undoMove = async (
		owner = { history: history.current, tabId: tabId ?? undefined, scope, panel: self },
		only?: MoveStep,
	) => {
		if (owner.history.size === 0) return;
		const current = () => owner.history === history.current;
		setMoving(true);
		try {
			const undone = await owner.history.undo(mutation => window.omp.fs.mutate(mutation, owner.tabId), only);
			if (current()) setSelection(NO_SELECTION);
			// The panel mounted now, which a toast's Undo may outlive, lets go of what went back (blocker 1 of delta review 2).
			if (undone) {
				announceGone(
					owner.scope,
					undone.restored.map(item => item.from),
					owner.panel,
				);
				reportStayed(undone.failed, t("filesPanel.undoFailed"));
			}
		} catch (cause) {
			toastError({ title: t("filesPanel.undoFailed"), error: cause });
		} finally {
			if (current()) setUndoSteps(owner.history.size);
			setMoving(false);
			if (current()) await refreshAfterMove();
		}
	};
	/** Each entry to the Trash through the one `trash` write; a failure stops only its own entry. */
	const trashEntries = async (entries: Entry[]) => {
		const from = scope;
		announceGone(
			from,
			entries.map(entry => entry.path),
		);
		if (entries.length === 1) return mutate({ op: "trash", path: entries[0].path });
		const folders = entries.filter(entry => entry.kind === "dir").map(entry => entry.path);
		const failed: IpcFsMoved[] = [];
		for (const entry of entries) {
			// What sits inside a picked folder goes with it.
			if (folders.some(folder => entry.path.startsWith(`${folder}/`))) continue;
			try {
				const result = await window.omp.fs.mutate({ op: "trash", path: entry.path }, tabId ?? undefined);
				if (!result.ok) failed.push({ path: entry.path, error: result.error, code: result.code });
			} catch (cause) {
				failed.push({ path: entry.path, error: cause instanceof Error ? cause.message : String(cause) });
			}
		}
		setSelectedId(null);
		// Again for what went: a row clicked while it was on its way (blocker 2 of delta review 2).
		announceGone(
			from,
			entries.map(entry => entry.path).filter(path => !failed.some(item => item.path === path)),
			self,
		);
		reportStayed(failed, t("filesPanel.changeFailed"));
		await refreshAfterMove();
	};
	/**
	 * Opens the Trash confirm for `entries`, each held to the identity it is listed with now. One taken with its
	 * identity (a row's menu) keeps it, and is left out once its path holds another entry.
	 */
	const askTrash = (entries: Entry[]) => {
		const held = entries
			.filter(entry => !("id" in entry) || stillListed(entry, listed.current))
			.map(entry => ("id" in entry ? entry : { ...entry, id: listed.current.get(`${entry.kind}:${entry.path}`) }));
		if (held.length > 0) setTrashing(held);
	};
	const pickedEntries = (): Entry[] =>
		[...selection.picked].map(id => ({ kind: id.startsWith("dir:") ? "dir" : "file", path: entryPath(id) }));
	const togglePick = (id: EntryId) =>
		setSelection(current => updateSelection(current, shownIds(tree, query, expanded), id, "toggle"));
	const startCreate = (op: "createFile" | "createFolder", parent: string) => {
		setQuery("");
		if (parent) expandTo(parent, true);
		setEditing({ op, parent });
	};
	const startRename = (entry: Entry) => {
		setQuery("");
		setEditing({ op: "rename", entry });
	};
	/** Folder new entries go into: the selected folder, else the project root. */
	const createParent = selectedId?.startsWith("dir:") ? selectedId.slice(4) : "";

	const createItems = (parent: string): ContextMenuItem[] => [
		{
			id: "new-file",
			label: t("filesPanel.newFile"),
			icon: FilePlus,
			onSelect: () => startCreate("createFile", parent),
		},
		{
			id: "new-folder",
			label: t("filesPanel.newFolder"),
			icon: FolderPlus,
			onSelect: () => startCreate("createFolder", parent),
		},
	];

	const menuItems = (entry: Entry): ContextMenuItem[] => {
		const items: ContextMenuItem[] = [];
		const id = `${entry.kind}:${entry.path}`;
		const picked = selection.picked;
		const pickedHere = picked.has(id) && picked.size > 1;
		const intoHere = entry.kind === "dir" ? moveItems(picked, entry.path).length : 0;
		if (intoHere > 0)
			items.push({
				id: "move-here",
				label: t("filesPanel.moveHere", { count: intoHere }),
				icon: FolderInput,
				disabled: moving,
				onSelect: () => void moveTo(picked, entry.path),
			});
		if (entry.kind === "dir") items.push(...createItems(entry.path));
		else
			items.push({
				id: "mention",
				label: t("filesPanel.insertMention"),
				icon: AtSign,
				onSelect: () =>
					window.dispatchEvent(new CustomEvent("omp:insert-mention", { detail: { path: entry.path, tabId } })),
			});
		items.push(
			{
				id: "select",
				label: t(picked.has(id) ? "filesPanel.deselect" : "filesPanel.select"),
				icon: SquareCheck,
				separatorBefore: true,
				onSelect: () => togglePick(id),
			},
			{
				id: "rename",
				label: t("filesPanel.rename"),
				icon: Pencil,
				onSelect: () => startRename(entry),
			},
			{
				id: "trash",
				label: pickedHere ? t("filesPanel.trashPicked", { count: picked.size }) : t("filesPanel.trash"),
				icon: Trash2,
				danger: true,
				onSelect: () => askTrash(pickedHere ? pickedEntries() : [entry]),
			},
		);
		if (!remote)
			items.push({
				id: "reveal",
				label: t(PLATFORM === "windows" ? "markdown.path.revealExplorer" : "markdown.path.revealFinder"),
				icon: FolderOpen,
				separatorBefore: true,
				onSelect: () =>
					void window.omp.system.revealPath(entry.path, tabId ?? undefined).then(
						result => {
							if (!result.ok) toastError({ title: t("markdown.link.nativeFailed"), error: result });
						},
						cause => toastError({ title: t("markdown.link.nativeFailed"), error: cause }),
					),
			});
		items.push({
			id: "copy",
			label: t("markdown.path.copy"),
			icon: Copy,
			separatorBefore: remote,
			onSelect: () =>
				void copyText(entry.path).then(ok =>
					toast(
						ok
							? { variant: "success", message: t("common.copied") }
							: { variant: "error", message: t("common.copyFailed") },
					),
				),
		});
		return items;
	};

	// A folder link in a reply: once the tree is loaded, expand down to the
	// folder, select it and scroll it into view, then clear the request.
	useEffect(() => {
		if (!revealPath || loading) return;
		useUiStore.setState({ filesRevealPath: null });
		const relative = workspaceRelativePath(revealPath, cwd);
		if (!relative) return;
		const segments = relative.split("/");
		const ids = segments.map((_, index) => `dir:${segments.slice(0, index + 1).join("/")}`);
		setQuery("");
		setExpanded(prev => new Set([...prev, ...ids]));
		setSelectedId(ids[ids.length - 1]);
	}, [revealPath, loading, cwd]);

	/** ⌘/Ctrl and Shift as the tree's current click or key press holds them (`selectionMode`). */
	const heldKeys = useRef<{ shiftKey?: boolean; metaKey?: boolean; ctrlKey?: boolean }>({});
	const holdKeys = (event: { shiftKey: boolean; metaKey: boolean; ctrlKey: boolean }) => {
		heldKeys.current = { shiftKey: event.shiftKey, metaKey: event.metaKey, ctrlKey: event.ctrlKey };
	};
	/** Path a tree click just opened; FilePreview keeps it when that click turns out to be a double-click. */
	const keepArm = useRef<string | null>(null);
	// Wire file activation: clicking a file previews it, clicking a dir toggles.
	const onNodeClick = useCallback(
		(id: string) => {
			const mode = selectionMode(heldKeys.current, PLATFORM === "mac");
			if (mode !== "replace") {
				// Picking rows never opens or folds one; the first pick ranges from the row selected before, if it shows.
				const shown = shownIds(tree, query, expanded);
				setSelection(current =>
					updateSelection(
						current.anchor || !selectedId || !shown.includes(selectedId)
							? current
							: { picked: new Set([selectedId]), anchor: selectedId },
						shown,
						id,
						mode,
					),
				);
				return;
			}
			setSelection(NO_SELECTION);
			if (id.startsWith("file:")) {
				keepArm.current = id.slice(5);
				openFilePreview(id.slice(5));
			} else if (id.startsWith("dir:")) {
				setSelectedId(id);
				setExpanded(prev => {
					const next = new Set(prev);
					if (next.has(id)) next.delete(id);
					else next.add(id);
					return next;
				});
			}
		},
		[openFilePreview, tree, query, expanded, selectedId],
	);

	// biome-ignore lint/correctness/useExhaustiveDependencies: mutate is rebuilt each render and reads the latest tab; the listed state decides the rows.
	const nodes = useMemo<TreeNode[]>(() => {
		const field = (initial: string, label: string, submit: (name: string) => void) => (
			<EntryNameField initial={initial} label={label} onCancel={() => setEditing(null)} onSubmit={submit} />
		);
		const createNode = (op: "createFile" | "createFolder", parent: string): TreeNode => ({
			id: "edit:new",
			label: field(
				"",
				t(op === "createFile" ? "filesPanel.newFile" : "filesPanel.newFolder"),
				name => void mutate({ op, parent, name }),
			),
			icon:
				op === "createFolder" ? (
					<Folder className="size-(--sc-icon-sm)" />
				) : (
					<FileIcon path="" className="size-(--sc-icon-sm)" />
				),
		});
		const toNode = (entry: FsTreeEntry): TreeNode => {
			const id = `${entry.kind}:${entry.path}`;
			const isDir = entry.kind === "dir";
			const renaming = editing?.op === "rename" && editing.entry.path === entry.path;
			const children = entry.children?.map(toNode) ?? [];
			if (isDir && editing && editing.op !== "rename" && editing.parent === entry.path)
				children.unshift(createNode(editing.op, entry.path));
			const mark = git.files.get(entry.path);
			return {
				id,
				label: renaming
					? field(
							entry.name,
							t("filesPanel.rename"),
							name => void mutate({ op: "rename", path: entry.path, name }),
						)
					: entry.name,
				icon: isDir ? (
					expanded.has(id) ? (
						<FolderOpen className="size-(--sc-icon-sm)" />
					) : (
						<Folder className="size-(--sc-icon-sm)" />
					)
				) : (
					<FileIcon path={entry.path} className="size-(--sc-icon-sm)" />
				),
				trailing: mark ? (
					<Tooltip content={t(GIT_MARK_STYLE[mark].label)} describe={false}>
						<span
							className={`ms-1 shrink-0 font-mono text-sc-xs ${GIT_MARK_STYLE[mark].color}`}
							data-git-mark={mark}
						>
							{mark}
							<span className="sr-only">{t(GIT_MARK_STYLE[mark].label)}</span>
						</span>
					</Tooltip>
				) : isDir && git.dirs.has(entry.path) ? (
					// A bare dot says nothing: the bubble names it, and the padding makes the 6 px dot hoverable.
					<Tooltip content={t("filesPanel.git.inside")} describe={false}>
						<span className="-my-1.5 ms-0.5 inline-flex shrink-0 p-1.5" data-git-mark="dir">
							<span aria-hidden className="inline-flex size-1.5 rounded-full bg-(--sc-text-muted)" />
							<span className="sr-only">{t("filesPanel.git.inside")}</span>
						</span>
					</Tooltip>
				) : undefined,
				onClick: renaming ? undefined : () => onNodeClick(id),
				onMenu: anchor =>
					setMenu({
						anchor,
						entry: { kind: entry.kind === "dir" ? "dir" : "file", path: entry.path, id: entry.id },
					}),
				onDragStart: renaming
					? undefined
					: event => {
							event.dataTransfer.setData(FILE_DRAG_TYPE, JSON.stringify({ path: entry.path, tabId }));
							event.dataTransfer.setData("text/plain", entry.path);
							// A picked row carries every picked row; another row only itself.
							const ids = selection.picked.has(id) ? [...selection.picked] : [id];
							event.dataTransfer.setData(FILES_MOVE_DRAG_TYPE, JSON.stringify({ tabId: tabId ?? null, ids }));
							event.dataTransfer.effectAllowed = "copyMove";
						},
				children: children.length > 0 ? children : undefined,
			};
		};
		const roots = query.trim()
			? searchFiles(tree, query).map(entry => ({ ...toNode(entry), label: entry.path }))
			: tree.map(toNode);
		return editing && editing.op !== "rename" && editing.parent === ""
			? [createNode(editing.op, ""), ...roots]
			: roots;
	}, [tree, query, expanded, onNodeClick, editing, git, t, tabId, selection]);

	const fileCount = useMemo(() => countFiles(tree), [tree]);

	if (filePreviewPath)
		return <FilePreview key={filePreviewPath} keepArm={keepArm} path={filePreviewPath} tabId={tabId ?? undefined} />;

	return (
		<div className="omp-explorer flex h-full min-h-0 min-w-0 flex-col">
			<PanelToolbar className="gap-1 px-2 py-0.5">
				<span className="min-w-0 flex-1 truncate text-sc-xs leading-4 font-medium" title={cwd}>
					{basename(cwd)}
				</span>
				{fileCount > 0 && (
					<span className="sr-only" data-file-count>
						{t(truncated ? "filesPanel.countMore" : "filesPanel.count", {
							count: fileCount,
						})}
					</span>
				)}
				<IconButton
					disabled={expanded.size === 0}
					icon={<ListCollapse />}
					label={t("prCenter.files.collapseAll")}
					onClick={() => setExpanded(new Set())}
					size="sm"
				/>
				<IconButton
					data-files-undo
					disabled={undoSteps === 0 || moving}
					icon={<Undo2 />}
					label={t("filesPanel.undoMove")}
					onClick={() => void undoMove()}
					size="sm"
				/>
				<IconButton
					disabled={loading}
					icon={<RefreshCw />}
					label={t("filesPanel.refresh")}
					onClick={refresh}
					size="sm"
				/>
				<MenuButton
					align="end"
					disabled={error !== null}
					icon={<Ellipsis />}
					items={[
						{
							id: "dotfiles",
							label: t("filesPanel.dotfiles"),
							checked: !hideDotfiles,
							onSelect: () => changeFilters(!hideDotfiles, showIgnored),
						},
						{
							id: "ignored",
							label: t("filesPanel.ignored"),
							checked: showIgnored,
							onSelect: () => changeFilters(hideDotfiles, !showIgnored),
						},
						{
							id: "open-workspace",
							label: t("filesPanel.openFolder"),
							icon: FolderOpen,
							separatorBefore: true,
							disabled: remote || !tabId || !cwd,
							disabledReason: t("filesPanel.openOnOwner"),
							onSelect: () => {
								if (!tabId || remote || !cwd) return;
								void window.omp.system.openPath(".", tabId).then(
									result => {
										if (result.ok) toast({ variant: "success", message: t("filesPanel.openRequested") });
										else toastError({ title: t("markdown.link.nativeFailed"), error: result });
									},
									error => toastError({ title: t("markdown.link.nativeFailed"), error }),
								);
							},
						},
						...createItems(createParent),
						...(moveItems(selection.picked, "").length > 0
							? [
									{
										id: "move-root",
										label: t("filesPanel.moveToRoot", { count: moveItems(selection.picked, "").length }),
										icon: FolderInput,
										disabled: moving,
										onSelect: () => void moveTo(selection.picked, ""),
									},
								]
							: []),
					]}
					label={t("filesPanel.actions")}
					size="sm"
				/>
			</PanelToolbar>
			<div className="flex shrink-0 flex-col gap-1.5 border-b border-(--sc-line) px-2 py-1.5">
				<SegmentedChoice
					aria-label={t("filesPanel.search")}
					fit="equal"
					onChange={mode => setContentSearch(mode === "contents")}
					optionAttr="data-files-search-mode"
					options={[
						{ value: "names", label: t("filesPanel.names") },
						{ value: "contents", label: t("filesPanel.contents") },
					]}
					value={contentSearch ? "contents" : "names"}
				/>
				{!contentSearch && selection.picked.size > 0 && (
					<div className="flex min-w-0 items-center gap-1" data-files-picked>
						<span aria-live="polite" className="min-w-0 flex-1 truncate text-sc-xs text-(--sc-text-muted)">
							{t("filesPanel.pickedCount", { count: selection.picked.size })}
						</span>
						<IconButton
							disabled={moving}
							icon={<Trash2 />}
							label={t("filesPanel.trashPicked", { count: selection.picked.size })}
							onClick={() => askTrash(pickedEntries())}
							size="sm"
						/>
						<IconButton
							icon={<X />}
							label={t("filesPanel.clearPicked")}
							onClick={() => setSelection(NO_SELECTION)}
							size="sm"
						/>
					</div>
				)}
				{!contentSearch && (
					<div className="min-w-0 flex-1">
						<SearchField
							controlSize="sm"
							label={t("filesPanel.search")}
							leadingIcon={<ListFilter />}
							placeholder={t("filesPanel.find")}
							value={query}
							onValueChange={setQuery}
						/>
						{truncated && (
							<p className="mt-1 text-sc-xs text-(--sc-text-muted)">
								{t("filesPanel.searchLimit", { files: MAX_FILES, depth: MAX_DEPTH })}
							</p>
						)}
					</div>
				)}
			</div>
			{contentSearch ? (
				<FileContentSearch focusSeq={searchSeq} tabId={tabId ?? undefined} />
			) : (
				// The tree's own keys: ⌘Z/Ctrl+Z undoes the last move, Escape lets go of the picked rows. Rows dragged onto
				// a folder move into it, onto a file into its folder, onto the space below the rows into the project folder.
				<div
					className="min-h-0 flex-1 overflow-y-auto px-1 pb-2 [&_[data-tree-drop]]:outline-(length:--sc-focus-width) [&_[data-tree-drop]]:-outline-offset-1 [&_[data-tree-drop]]:outline-(--sc-focus-ring)"
					data-files-tree
					// The keys held for a row's click (its press comes first) or Enter, read by `onNodeClick`: the shared
					// tree passes none.
					onMouseDown={holdKeys}
					onKeyDownCapture={holdKeys}
					onDragOver={event => {
						if (!Array.from(event.dataTransfer.types).includes(FILES_MOVE_DRAG_TYPE)) return;
						event.preventDefault();
						event.dataTransfer.dropEffect = "move";
						markDrop(event.currentTarget, dropRow(event.target));
					}}
					onDragLeave={event => {
						if (!event.currentTarget.contains(event.relatedTarget as Node | null))
							markDrop(event.currentTarget, null);
					}}
					onDrop={event => {
						markDrop(event.currentTarget, null);
						const dropped = readMoveDrag(event.dataTransfer.getData(FILES_MOVE_DRAG_TYPE), tabId);
						if (!dropped) return;
						event.preventDefault();
						const id = dropRow(event.target)?.getAttribute("data-tree-id") ?? "";
						void moveTo(
							dropped,
							id.startsWith("dir:") ? id.slice(4) : id.startsWith("file:") ? parentFolder(id.slice(5)) : "",
						);
					}}
					onKeyDown={event => {
						if (event.target instanceof HTMLInputElement) return;
						const mod = PLATFORM === "mac" ? event.metaKey : event.ctrlKey;
						if (mod && !event.shiftKey && !event.altKey && event.key.toLowerCase() === "z" && undoSteps > 0) {
							event.preventDefault();
							void undoMove();
						} else if (event.key === "Escape" && selection.picked.size > 0) {
							event.preventDefault();
							setSelection(NO_SELECTION);
						}
					}}
				>
					{loading && tree.length === 0 ? (
						<SkeletonRows className="py-1" label={t("filesPanel.scanning")} widths={FILES_SKELETON_WIDTHS} />
					) : error !== null ? (
						<EmptyState
							actions={
								<Button onClick={() => void load()} size="sm" variant="secondary">
									{t("common.retry")}
								</Button>
							}
							description={<ErrorDetail error={error} />}
							size="sm"
							title={ipcErrorCode(error) ? errorMessage(error) : t("filesPanel.unavailable")}
						/>
					) : nodes.length === 0 ? (
						<EmptyState
							className="omp-explorer-empty"
							size="sm"
							title={t(query.trim() ? "filesPanel.noMatch" : "filesPanel.empty")}
							actions={
								query.trim() ? (
									<Button size="sm" variant="secondary" onClick={() => setQuery("")}>
										{t("common.clear")}
									</Button>
								) : undefined
							}
						/>
					) : (
						<TreeView
							emptyMessage={t("filesPanel.empty")}
							className="omp-files-tree"
							expanded={expanded}
							nodes={nodes}
							onExpandedChange={setExpanded}
							picked={selection.picked}
							selectedId={selection.picked.size > 0 ? null : selectedId}
						/>
					)}
				</div>
			)}
			{menu && (
				<ContextMenu
					ariaLabel={menu.entry.path}
					items={menuItems(menu.entry).map(item => ({
						...item,
						onSelect: () => {
							setMenu(null);
							item.onSelect();
						},
					}))}
					onClose={() => setMenu(null)}
					x={menu.anchor.x}
					y={menu.anchor.y}
				/>
			)}
			<ConfirmDialog
				open={trashing !== null}
				title={
					trashing && trashing.length > 1
						? t("filesPanel.trashPickedTitle", { count: trashing.length })
						: t(trashing?.[0]?.kind === "dir" ? "filesPanel.trashFolderTitle" : "filesPanel.trashFileTitle")
				}
				consequence={
					trashing && trashing.length > 1
						? t("filesPanel.trashPickedMessage", { names: trashing.map(entry => entry.path).join(", ") })
						: t("filesPanel.trashMessage", { name: trashing?.[0]?.path ?? "" })
				}
				confirmLabel={t("filesPanel.trash")}
				onConfirm={() => {
					// Only what is still the entry the confirm was opened for: never another one made since at its path.
					const entries = trashing?.filter(entry => stillListed(entry, listed.current));
					setTrashing(null);
					if (entries?.length) void trashEntries(entries);
				}}
				onCancel={() => setTrashing(null)}
			/>
		</div>
	);
}
