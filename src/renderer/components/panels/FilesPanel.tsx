/**
 * Files panel: workspace file tree (`fs:list` / `fs:read`), in-drawer file viewer/editor,
 * multi-select move + undo (F02, `files-selection.ts`), and `@mention` insertion.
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
import { useShellMode } from "../../hooks/use-shell-mode";
import { useBotFolderName } from "../../lib/bot-folder-name";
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
	isWithin,
	MoveHistory,
	type MoveStep,
	moveItems,
	moveOutcome,
	NO_SELECTION,
	parentOf,
	selectionMode,
	updateSelection,
} from "./files-selection";
import { PanelToolbar } from "./PanelChrome";
import { causeMessage, toggleSetItem } from "./panel-hooks";
import { PanelExpandButton } from "./panel-primitives";
import { EDITABLE_KINDS, FileEditor } from "./viewers/FileEditor";
import { FileIcon, FileViewer } from "./viewers/FileViewer";
import { viewerKind } from "./viewers/file-kind";
import { hasKeptDraft } from "./viewers/kept-drafts";
import type { FileInfo } from "./viewers/viewer-chrome";

const MAX_FILES = 2000;
const MAX_DEPTH = 8;
const FILES_SKELETON_WIDTHS = [46, 62, 54, 70, 38, 58, 50] as const;
const TREE_PERSIST_MAX = 1500;
const FILES_MOVE_DRAG_TYPE = "application/x-momo-files-move";
const MOVE_ASK_DELAYS_MS = [1_000, 2_000, 4_000, 8_000, 15_000];
const MOVE_ASK_FOR_MS = 9 * 60_000;
const EXECUTABLE =
	/\.(app|bat|cmd|com|command|cpl|exe|jar|js|jse|lnk|msc|msi|pif|pkg|ps1|scpt|scr|sh|tool|url|vbe|vbs|workflow|wsf)$/i;
const DISK_WATCH_MS = 2000;

interface Entry {
	kind: "file" | "dir";
	path: string;
	id?: string;
}
type Editing = { op: "createFile" | "createFolder"; parent: string } | { op: "rename"; entry: Entry };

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
	files: Map<string, GitMark>;
	dirs: Set<string>;
}
const NO_GIT: GitDecorations = { files: new Map(), dirs: new Set() };

const entryKey = (entry: Pick<Entry, "kind" | "path">): EntryId => `${entry.kind}:${entry.path}`;
const normSlashes = (value: string) => value.replaceAll("\\", "/").replace(/\/+$/, "");
const filesScope = (device: string | undefined, cwd: string) => `${device ?? ""}|${normSlashes(cwd)}`;
const stillListed = (entry: Entry, ids: Map<EntryId, string | undefined>) => {
	const key = entryKey(entry);
	return ids.has(key) && ids.get(key) === entry.id;
};

const dispatchMention = (path: string, tabId: string | null | undefined) =>
	window.dispatchEvent(new CustomEvent("omp:insert-mention", { detail: { path, tabId } }));

/** Runs a `window.omp.system.*` action and toasts on failure (and optionally on success). */
function runSystemAction(call: Promise<{ ok: boolean; error?: string }>, failTitle: string, okMessage?: string): void {
	void call.then(
		result => {
			if (result.ok) {
				if (okMessage) toast({ variant: "success", message: okMessage });
			} else toastError({ title: failTitle, error: result });
		},
		error => toastError({ title: failTitle, error }),
	);
}

function readMoveDrag(data: string, tabId: string | null | undefined): EntryId[] | null {
	try {
		const value = JSON.parse(data) as { ids?: unknown; tabId?: unknown } | null;
		if (!value || typeof value !== "object" || !Array.isArray(value.ids)) return null;
		if (!("tabId" in value) || (value.tabId ?? null) !== (tabId ?? null)) return null;
		const ids = value.ids.filter((id): id is string => typeof id === "string" && /^(file|dir):./.test(id));
		return ids.length > 0 ? ids : null;
	} catch {
		return null;
	}
}

/** The tree's view of `get_git_changes`: paths re-rooted from the checkout to the tab's folder (C39). */
export function gitDecorations(changes: RpcGitChanges, cwd: string): GitDecorations {
	const root = normSlashes(changes.root ?? "");
	const base = normSlashes(cwd);
	if (!changes.isRepo || !root || !isWithin(base, root)) return NO_GIT;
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
		for (let slash = path.indexOf("/"); slash >= 0; slash = path.indexOf("/", slash + 1)) {
			result.dirs.add(path.slice(0, slash));
		}
	}
	return result;
}

/** Inline name field for a new or renamed entry: Enter or blur commits, Escape cancels. */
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
	const focused = useRef(false);
	useEffect(() => {
		const frame = requestAnimationFrame(() => {
			const input = ref.current;
			if (!input || focused.current) return;
			input.focus();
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
				if (event.key === "Enter" || event.key === "Escape") {
					event.preventDefault();
					if (event.key === "Escape") event.stopPropagation();
					finish(event.key === "Enter");
				}
			}}
		/>
	);
}

function visibleIds(entries: FsTreeEntry[], expanded: ReadonlySet<string>, out: EntryId[] = []): EntryId[] {
	for (const entry of entries) {
		const id = entryKey(entry);
		out.push(id);
		if (entry.kind === "dir" && expanded.has(id)) visibleIds(entry.children ?? [], expanded, out);
	}
	return out;
}

function shownIds(tree: FsTreeEntry[], query: string, expanded: ReadonlySet<string>): EntryId[] {
	return query.trim() ? searchFiles(tree, query).map(entryKey) : visibleIds(tree, expanded);
}

const dropRow = (target: EventTarget | null) => (target instanceof Element ? target.closest("[data-tree-id]") : null);

function markDrop(tree: Element, row: Element | null): void {
	for (const marked of tree.querySelectorAll("[data-tree-drop]"))
		if (marked !== row) marked.removeAttribute("data-tree-drop");
	row?.setAttribute("data-tree-drop", "");
}

let moveToastSeq = 0;
const goneListeners = new Set<(scope: string, paths: string[], landed: object | null) => void>();

function announceGone(scope: string, paths: string[], landed: object | null = null): void {
	if (paths.length === 0) return;
	for (const listener of goneListeners) listener(scope, paths, landed);
}

function identities(
	entries: FsTreeEntry[],
	out = new Map<EntryId, string | undefined>(),
): Map<EntryId, string | undefined> {
	for (const entry of entries) {
		out.set(entryKey(entry), entry.id);
		if (entry.children) identities(entry.children, out);
	}
	return out;
}

/** Polls the host by `opId` when a move's response was lost on the wire. */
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

/** `path` as a workspace-relative POSIX path ("" for root), or null when outside `cwd`. */
export function workspaceRelativePath(path: string, cwd: string): string | null {
	const target = normSlashes(path);
	const root = normSlashes(cwd);
	const absolute = target.startsWith("/") || /^[A-Za-z]:\//.test(target);
	if (!absolute) return target.replace(/^(\.\/)+/, "").replace(/^\.$/, "");
	if (!root) return null;
	if (target === root) return "";
	return target.startsWith(`${root}/`) ? target.slice(root.length + 1) : null;
}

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
	const expanded = useUiStore(s => s.filePreviewExpanded);
	const line = useUiStore(s => s.filePreviewLine);
	const fileTabs = useUiStore(s => s.fileTabs);
	const pendingSwitch = useUiStore(s => s.pendingFileSwitch !== null);
	const ui = useUiStore.getState();
	const expandable = useShellMode() !== "phone" || expanded;
	const isPreviewTab = fileTabs.some(tab => tab.path === path && tab.preview);
	const [info, setInfo] = useState<FileInfo | null>(null);
	const [revision, setRevision] = useState(0);
	const [gone, setGone] = useState(false);
	const [confirmRun, setConfirmRun] = useState(false);
	const [keptOnOpen] = useState(() => {
		const tab = useTabsStore.getState().tabs.find(entry => entry.id === tabId);
		return EDITABLE_KINDS[viewerKind(path)] === true && hasKeptDraft(tab?.device, tab?.cwd ?? "", path);
	});
	const [editing, setEditing] = useState(keptOnOpen);
	const [dirty, setDirty] = useState(false);
	const discarded = useRef(false);
	const [pendingLeave, setPendingLeave] = useState<(() => void) | null>(null);
	const stampRef = useRef<number | null>(null);
	const kind = viewerKind(path);
	const fileName = basename(path);

	// The effects below read the store themselves: `ui` is the state of one render, a new object after every change, and
	// as a dependency it ran their cleanup on each one (the unsaved-edits dialog closed as it opened).
	useEffect(() => {
		if (keptOnOpen) useUiStore.getState().keepFileOpen(path);
	}, [keptOnOpen, path]);

	// C18: reload on external disk change; flag vanished files.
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
				if (stampRef.current !== null && result.mtimeMs !== stampRef.current) setRevision(v => v + 1);
				stampRef.current = result.mtimeMs;
			} catch {}
		};
		void check();
		const timer = window.setInterval(() => void check(), DISK_WATCH_MS);
		return () => {
			active = false;
			window.clearInterval(timer);
		};
	}, [path, tabId]);

	useEffect(() => useUiStore.getState().setFileEditDirty(editing && dirty), [editing, dirty]);
	useEffect(
		() => () => {
			const { setFileEditDirty, resolveFileSwitch } = useUiStore.getState();
			setFileEditDirty(false);
			resolveFileSwitch(false);
		},
		[],
	);

	const leaveEditor = (action: () => void) => (editing && dirty ? setPendingLeave(() => action) : action());
	const onSaved = useCallback((mtimeMs: number, size: number) => {
		stampRef.current = mtimeMs;
		setInfo(previous => ({ ...previous, size }));
	}, []);

	const kindLabel = t(`fileViewer.kind.${kind}`);
	const folder = parentOf(path);

	return (
		<div
			className="omp-slide-in-right flex h-full min-h-0 min-w-0 flex-col"
			onMouseDownCapture={event => {
				if (keepArm.current === path && event.detail >= 2) ui.keepFileOpen(path);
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
							if (id !== path) ui.openFilePreview(id);
						}}
						tabs={fileTabs.map(tab => {
							const name = basename(tab.path);
							return {
								id: tab.path,
								label: name,
								leading: <FileIcon className="size-(--sc-icon-sm) shrink-0" path={tab.path} />,
								tooltip: tab.preview ? `${tab.path} — ${t("filesPanel.previewTab")}` : tab.path,
								attrs: { "data-file-tab": tab.path, "data-preview-file-tab": tab.preview ? "" : undefined },
								className: tab.preview ? "max-w-48 min-w-24 italic" : "max-w-48 min-w-24",
								onDoubleClick: () => ui.keepFileOpen(tab.path),
								onClose: () => ui.closeFileTab(tab.path),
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
						onClick={() => leaveEditor(ui.closeFilePreview)}
						size="sm"
					/>
					<FileIcon className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-subtle)" path={path} />
					<span
						className={`min-w-0 flex-1 text-sc-sm [overflow-wrap:anywhere] ${isPreviewTab ? "italic" : ""}`}
						data-file-preview-title
						title={isPreviewTab ? `${path} — ${t("filesPanel.previewTab")}` : path}
					>
						{fileName}
					</span>
					<div className="flex shrink-0 items-center gap-0.5">
						{isPreviewTab && (
							<IconButton
								icon={<Pin />}
								label={t("filesPanel.keepOpen")}
								onClick={() => ui.keepFileOpen(path)}
								size="sm"
							/>
						)}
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
										ui.keepFileOpen(path);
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
							onClick={() => {
								dispatchMention(path, tabId);
								leaveEditor(ui.closeFilePreview);
							}}
							size="sm"
						/>
						{expandable && <PanelExpandButton expanded={expanded} onToggle={ui.toggleFilePreviewExpanded} />}
					</div>
				</div>
				<div className="flex min-w-0 flex-wrap items-baseline gap-x-2 ps-9 text-sc-xs text-(--sc-text-subtle)">
					{folder && (
						<span className="min-w-0 text-sc-sm [overflow-wrap:anywhere]" data-file-folder>
							{folder.split("/").map((part, index) => (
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
						onDirtyChange={setDirty}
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
				consequence={t("filesPanel.runMessage", { name: fileName })}
				confirmLabel={t("filesPanel.runConfirm")}
				onConfirm={() => {
					setConfirmRun(false);
					runSystemAction(window.omp.system.openPath(path, tabId), t("tools.path.openFailed"));
				}}
				onCancel={() => setConfirmRun(false)}
			/>
			<ConfirmDialog
				open={pendingLeave !== null || pendingSwitch}
				title={t("fileViewer.discardTitle")}
				consequence={t("fileViewer.discardMessage", { name: fileName })}
				confirmLabel={t("fileViewer.discard")}
				onConfirm={() => {
					const action = pendingLeave;
					discarded.current = true;
					setPendingLeave(null);
					setDirty(false);
					setEditing(false);
					action?.();
					ui.resolveFileSwitch(true);
				}}
				onCancel={() => {
					setPendingLeave(null);
					ui.resolveFileSwitch(false);
				}}
			/>
		</div>
	);
}

export function FilesPanel() {
	const t = useT();
	const tabId = useRuntimeTabId();
	const runtime = useSessionRuntime();
	const filePreviewPath = useUiStore(s => s.filePreviewPath);
	const revealPath = useUiStore(s => s.filesRevealPath);
	const searchSeq = useUiStore(s => s.filesSearchSeq);
	const openFilePreview = useUiStore.getState().openFilePreview;
	const tab = useTabsStore(s => s.tabs.find(entry => entry.id === tabId));
	const cwd = tab?.cwd ?? "";
	const device = tab?.device;
	const botFolderName = useBotFolderName();
	const botName = botFolderName(cwd, device);
	const remote = Boolean(device);

	const [contentSearch, setContentSearch] = useState(searchSeq > 0);
	useEffect(() => {
		if (searchSeq > 0) setContentSearch(true);
	}, [searchSeq]);

	const listVersion = useRef(0);
	const [query, setQuery] = useState("");
	const filterKey = `files:filters:${cwd}`;
	const [choice, setChoice] = useState<{
		device?: string;
		cwd: string;
		hideDotfiles: boolean;
		showIgnored: boolean;
	}>();
	const { hideDotfiles = false, showIgnored = false } =
		(choice?.cwd === cwd && choice.device === device ? choice : lastRead<typeof choice>(device, filterKey)) ?? {};
	const changeFilters = (nextHide: boolean, nextIgnored: boolean) => {
		const next = { device, cwd, hideDotfiles: nextHide, showIgnored: nextIgnored };
		rememberRead(device, filterKey, next);
		setChoice(next);
	};

	const treeKey = `files:tree:${Number(hideDotfiles)}:${Number(showIgnored)}:${cwd}`;
	const [tree, setTree] = useState<FsTreeEntry[]>(() => lastRead<FsTreeEntry[]>(device, treeKey) ?? []);
	const [loading, setLoading] = useState(true);
	const [truncated, setTruncated] = useState(false);
	const [error, setError] = useState<unknown>(null);
	const [expanded, setExpanded] = useState<Set<string>>(new Set());
	const [selectedId, setSelectedId] = useState<string | null>(null);
	const [git, setGit] = useState<GitDecorations>(NO_GIT);
	const [editing, setEditing] = useState<Editing | null>(null);
	const [menu, setMenu] = useState<{ anchor: ContextMenuAnchor; entry: Entry } | null>(null);
	const [trashing, setTrashing] = useState<Entry[] | null>(null);
	const [selection, setSelection] = useState<FilesSelection>(NO_SELECTION);
	const history = useRef(new MoveHistory());
	const [undoSteps, setUndoSteps] = useState(0);
	const [moving, setMoving] = useState(false);
	const self = useRef({}).current;
	const listed = useRef(new Map<EntryId, string | undefined>());

	/** Prunes stale selection, menu, rename/create editor, and pending Trash entries in one pass. */
	const pruneEntries = useCallback(
		(
			goneId: (id: EntryId) => boolean,
			keepEntry?: (entry: Entry) => boolean,
			keepParent?: (dir: string) => boolean,
		) => {
			const keeps = keepEntry ?? ((entry: Entry) => !goneId(entryKey(entry)));
			const keepsDir = keepParent ?? ((dir: string) => !goneId(`dir:${dir}`));
			setTrashing(current => {
				if (!current) return current;
				const kept = current.filter(keeps);
				return kept.length === current.length ? current : kept.length > 0 ? kept : null;
			});
			setMenu(current => (current && !keeps(current.entry) ? null : current));
			setEditing(current => {
				if (!current) return current;
				if (current.op === "rename") return keeps(current.entry) ? current : null;
				return current.parent === "" || keepsDir(current.parent) ? current : null;
			});
			setSelection(current => {
				const picked = new Set([...current.picked].filter(id => !goneId(id)));
				const anchor = current.anchor && picked.has(current.anchor) ? current.anchor : null;
				return picked.size === current.picked.size && anchor === current.anchor ? current : { picked, anchor };
			});
			setSelectedId(current => (current && goneId(current) ? null : current));
		},
		[],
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

	const forgetRows = useCallback(() => {
		listed.current = new Map();
		pruneEntries(() => true);
		setEditing(null);
		setTree([]);
		setTruncated(false);
	}, [pruneEntries]);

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
			const before = listed.current;
			const after = identities(result.entries);
			listed.current = after;
			pruneEntries(
				id => {
					if (!after.has(id)) return true;
					const was = before.get(id);
					const now = after.get(id);
					return was !== undefined && now !== undefined && was !== now;
				},
				entry => stillListed(entry, after),
				dir => after.has(`dir:${dir}`),
			);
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
	}, [tabId, device, treeKey, hideDotfiles, showIgnored, pruneEntries, forgetRows]);

	const refresh = useCallback(async () => {
		await load();
		void loadGit();
	}, [load, loadGit]);

	useEffect(() => {
		const shown = lastRead<FsTreeEntry[]>(device, treeKey) ?? [];
		listed.current = identities(shown);
		setTree(shown);
		setExpanded(new Set());
		pruneEntries(() => true);
		setEditing(null);
		void load();
		return () => {
			listVersion.current++;
		};
	}, [load, device, treeKey, pruneEntries]);

	useEffect(() => {
		setGit(NO_GIT);
		void loadGit();
	}, [loadGit]);

	// biome-ignore lint/correctness/useExhaustiveDependencies: a new tab, folder or computer starts a new history.
	useEffect(() => {
		history.current = new MoveHistory();
		setUndoSteps(0);
	}, [tabId, cwd, device]);

	const expandTo = useCallback((path: string, includeSelf: boolean) => {
		const segments = path.split("/").filter(Boolean);
		const count = includeSelf ? segments.length : segments.length - 1;
		const ids = segments.slice(0, count).map((_, index) => `dir:${segments.slice(0, index + 1).join("/")}`);
		setExpanded(prev => new Set([...prev, ...ids]));
	}, []);

	const letGo = useCallback(
		(paths: string[]) => pruneEntries(id => paths.some(path => isWithin(entryPath(id), path))),
		[pruneEntries],
	);
	const scope = filesScope(device, cwd);
	const currentOwner = () => ({ history: history.current, tabId: tabId ?? undefined, scope, panel: self });

	useEffect(() => {
		const listener = (from: string, paths: string[], landed: object | null) => {
			if (from !== scope) return;
			letGo(paths);
			if (landed && landed !== self) void refresh();
		};
		goneListeners.add(listener);
		const stop = window.omp.fs.onChanged(change => {
			if (filesScope(change.device, change.cwd) !== scope) return;
			letGo(change.gone);
			void refresh();
		});
		return () => {
			goneListeners.delete(listener);
			stop();
		};
	}, [scope, letGo, refresh, self]);

	const mutate = async (mutation: IpcFsMutation) => {
		const from = scope;
		setEditing(null);
		if (mutation.op === "rename") announceGone(from, [mutation.path]);
		try {
			const result = await window.omp.fs.mutate(mutation, tabId ?? undefined);
			if (!result.ok || !result.path) {
				toastError({ title: t("filesPanel.changeFailed"), error: result });
				return;
			}
			if (mutation.op === "rename" || mutation.op === "trash") announceGone(from, [mutation.path], self);
			await refresh();
			if (mutation.op === "trash") {
				setSelectedId(null);
				return;
			}
			expandTo(result.path, false);
			if (mutation.op !== "rename") {
				setSelectedId(`${mutation.op === "createFolder" ? "dir" : "file"}:${result.path}`);
			}
		} catch (cause) {
			toastError({ title: t("filesPanel.changeFailed"), error: cause });
		}
	};

	const reportStayed = (failed: IpcFsMoved[], title: string) => {
		if (failed.length === 0) return;
		const names = failed.map(item => item.path).join(", ");
		toastError({ title, error: { ...failed[0], error: `${names}: ${failed[0].error ?? ""}` } });
	};

	const withMoving = async (owner: ReturnType<typeof currentOwner>, fn: () => Promise<void>) => {
		setMoving(true);
		try {
			await fn();
		} finally {
			if (owner.history === history.current) setUndoSteps(owner.history.size);
			setMoving(false);
			if (owner.history === history.current) await refresh();
		}
	};

	const moveTo = async (ids: Iterable<EntryId>, folder: string) => {
		const items = moveItems(ids, folder);
		if (items.length === 0 || moving) return;
		const owner = currentOwner();
		setSelection(NO_SELECTION);
		announceGone(
			owner.scope,
			items.map(item => item.path),
		);
		await withMoving(owner, async () => {
			const opId = crypto.randomUUID();
			let result: IpcFsMutateResult | null = await window.omp.fs
				.mutate({ op: "move", items, opId }, owner.tabId)
				.catch((): IpcFsMutateResult => ({ ok: false, uncertain: true }));
			if (result.uncertain) result = await moveAfterLostAnswer(opId, owner.tabId);
			if (!result) return void toast({ variant: "warning", message: t("filesPanel.moveUnconfirmed") });
			if (!result.ok) return void toastError({ title: t("filesPanel.moveFailed"), error: result });
			const { moved, failed } = moveOutcome(result);
			announceGone(
				owner.scope,
				moved.map(item => item.from),
				owner.panel,
			);
			const step = owner.history.record(moved);
			if (owner.history !== history.current) return;
			if (folder) expandTo(folder, true);
			reportStayed(failed, t("filesPanel.moveFailed"));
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
		});
	};

	const undoMove = async (owner = currentOwner(), only?: MoveStep) => {
		if (owner.history.size === 0) return;
		await withMoving(owner, async () => {
			try {
				const undone = await owner.history.undo(mutation => window.omp.fs.mutate(mutation, owner.tabId), only);
				if (owner.history === history.current) setSelection(NO_SELECTION);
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
			}
		});
	};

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
			if (folders.some(folder => entry.path.startsWith(`${folder}/`))) continue;
			try {
				const result = await window.omp.fs.mutate({ op: "trash", path: entry.path }, tabId ?? undefined);
				if (!result.ok) failed.push({ path: entry.path, error: result.error, code: result.code });
			} catch (cause) {
				failed.push({ path: entry.path, error: causeMessage(cause) });
			}
		}
		setSelectedId(null);
		announceGone(
			from,
			entries.map(entry => entry.path).filter(path => !failed.some(item => item.path === path)),
			self,
		);
		reportStayed(failed, t("filesPanel.changeFailed"));
		await refresh();
	};

	const askTrash = (entries: Entry[]) => {
		const held = entries
			.filter(entry => !("id" in entry) || stillListed(entry, listed.current))
			.map(entry => ("id" in entry ? entry : { ...entry, id: listed.current.get(entryKey(entry)) }));
		if (held.length > 0) setTrashing(held);
	};

	const pickedEntries = (): Entry[] =>
		[...selection.picked].map(id => ({ kind: id.startsWith("dir:") ? "dir" : "file", path: entryPath(id) }));

	const startCreate = (op: "createFile" | "createFolder", parent: string) => {
		setQuery("");
		if (parent) expandTo(parent, true);
		setEditing({ op, parent });
	};

	const createParent = selectedId?.startsWith("dir:") ? entryPath(selectedId) : "";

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
		const id = entryKey(entry);
		const { picked } = selection;
		const pickedHere = picked.has(id) && picked.size > 1;
		const intoHere = entry.kind === "dir" ? moveItems(picked, entry.path).length : 0;
		const items: Array<ContextMenuItem | false> = [
			intoHere > 0 && {
				id: "move-here",
				label: t("filesPanel.moveHere", { count: intoHere }),
				icon: FolderInput,
				disabled: moving,
				onSelect: () => void moveTo(picked, entry.path),
			},
			...(entry.kind === "dir"
				? createItems(entry.path)
				: [
						{
							id: "mention",
							label: t("filesPanel.insertMention"),
							icon: AtSign,
							onSelect: () => dispatchMention(entry.path, tabId),
						},
					]),
			{
				id: "select",
				label: t(picked.has(id) ? "filesPanel.deselect" : "filesPanel.select"),
				icon: SquareCheck,
				separatorBefore: true,
				onSelect: () => setSelection(cur => updateSelection(cur, shownIds(tree, query, expanded), id, "toggle")),
			},
			{
				id: "rename",
				label: t("filesPanel.rename"),
				icon: Pencil,
				onSelect: () => {
					setQuery("");
					setEditing({ op: "rename", entry });
				},
			},
			{
				id: "trash",
				label: pickedHere ? t("filesPanel.trashPicked", { count: picked.size }) : t("filesPanel.trash"),
				icon: Trash2,
				danger: true,
				onSelect: () => askTrash(pickedHere ? pickedEntries() : [entry]),
			},
			!remote && {
				id: "reveal",
				label: t(PLATFORM === "windows" ? "markdown.path.revealExplorer" : "markdown.path.revealFinder"),
				icon: FolderOpen,
				separatorBefore: true,
				onSelect: () =>
					runSystemAction(
						window.omp.system.revealPath(entry.path, tabId ?? undefined),
						t("markdown.link.nativeFailed"),
					),
			},
			{
				id: "copy",
				label: t("markdown.path.copy"),
				icon: Copy,
				separatorBefore: remote,
				onSelect: () =>
					void copyText(entry.path).then(ok =>
						toast({ variant: ok ? "success" : "error", message: t(ok ? "common.copied" : "common.copyFailed") }),
					),
			},
		];
		return items.filter(Boolean) as ContextMenuItem[];
	};

	useEffect(() => {
		if (!revealPath || loading) return;
		useUiStore.setState({ filesRevealPath: null });
		const relative = workspaceRelativePath(revealPath, cwd);
		if (!relative) return;
		setQuery("");
		expandTo(relative, true);
		setSelectedId(`dir:${relative}`);
	}, [revealPath, loading, cwd, expandTo]);

	const heldKeys = useRef<{ shiftKey?: boolean; metaKey?: boolean; ctrlKey?: boolean }>({});
	const holdKeys = (event: { shiftKey: boolean; metaKey: boolean; ctrlKey: boolean }) => {
		heldKeys.current = { shiftKey: event.shiftKey, metaKey: event.metaKey, ctrlKey: event.ctrlKey };
	};
	const keepArm = useRef<string | null>(null);

	const onNodeClick = useCallback(
		(id: string) => {
			const mode = selectionMode(heldKeys.current, PLATFORM === "mac");
			if (mode !== "replace") {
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
				keepArm.current = entryPath(id);
				openFilePreview(entryPath(id));
			} else if (id.startsWith("dir:")) {
				setSelectedId(id);
				setExpanded(prev => toggleSetItem(prev, id));
			}
		},
		[openFilePreview, tree, query, expanded, selectedId],
	);

	// biome-ignore lint/correctness/useExhaustiveDependencies: mutate reads latest tab; listed state determines rows.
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
			const id = entryKey(entry);
			const isDir = entry.kind === "dir";
			const renaming = editing?.op === "rename" && editing.entry.path === entry.path;
			const children = entry.children?.map(toNode) ?? [];
			if (isDir && editing && editing.op !== "rename" && editing.parent === entry.path)
				children.unshift(createNode(editing.op, entry.path));
			const iconCls = "size-(--sc-icon-sm)";
			const mark = git.files.get(entry.path);
			const markMeta = mark ? GIT_MARK_STYLE[mark] : null;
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
						<FolderOpen className={iconCls} />
					) : (
						<Folder className={iconCls} />
					)
				) : (
					<FileIcon path={entry.path} className={iconCls} />
				),
				trailing: markMeta ? (
					<Tooltip content={t(markMeta.label)} describe={false}>
						<span className={`ms-1 shrink-0 font-mono text-sc-xs ${markMeta.color}`} data-git-mark={mark}>
							{mark}
							<span className="sr-only">{t(markMeta.label)}</span>
						</span>
					</Tooltip>
				) : isDir && git.dirs.has(entry.path) ? (
					<Tooltip content={t("filesPanel.git.inside")} describe={false}>
						<span className="-my-1.5 ms-0.5 inline-flex shrink-0 p-1.5" data-git-mark="dir">
							<span aria-hidden className="inline-flex size-1.5 rounded-full bg-(--sc-text-muted)" />
							<span className="sr-only">{t("filesPanel.git.inside")}</span>
						</span>
					</Tooltip>
				) : undefined,
				onClick: renaming ? undefined : () => onNodeClick(id),
				onMenu: anchor =>
					setMenu({ anchor, entry: { kind: isDir ? "dir" : "file", path: entry.path, id: entry.id } }),
				onDragStart: renaming
					? undefined
					: event => {
							event.dataTransfer.setData(FILE_DRAG_TYPE, JSON.stringify({ path: entry.path, tabId }));
							event.dataTransfer.setData("text/plain", entry.path);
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
	const moveToRootCount = moveItems(selection.picked, "").length;

	if (filePreviewPath)
		return <FilePreview key={filePreviewPath} keepArm={keepArm} path={filePreviewPath} tabId={tabId ?? undefined} />;

	return (
		<div className="omp-explorer flex h-full min-h-0 min-w-0 flex-col">
			<PanelToolbar className="gap-1 px-2 py-0.5">
				<span className="min-w-0 flex-1 truncate text-sc-xs leading-4 font-medium" title={botName ?? cwd}>
					{botName ?? basename(cwd)}
				</span>
				{fileCount > 0 && (
					<span className="sr-only" data-file-count>
						{t(truncated ? "filesPanel.countMore" : "filesPanel.count", { count: fileCount })}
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
					onClick={() => void refresh()}
					size="sm"
				/>
				<MenuButton
					align="end"
					disabled={error !== null}
					icon={<Ellipsis />}
					items={
						[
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
									if (tabId && !remote && cwd)
										runSystemAction(
											window.omp.system.openPath(".", tabId),
											t("markdown.link.nativeFailed"),
											t("filesPanel.openRequested"),
										);
								},
							},
							...createItems(createParent),
							moveToRootCount > 0 && {
								id: "move-root",
								label: t("filesPanel.moveToRoot", { count: moveToRootCount }),
								icon: FolderInput,
								disabled: moving,
								onSelect: () => void moveTo(selection.picked, ""),
							},
						].filter(Boolean) as ContextMenuItem[]
					}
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
				<div
					className="min-h-0 flex-1 overflow-y-auto px-1 pb-2 [&_[data-tree-drop]]:outline-(length:--sc-focus-width) [&_[data-tree-drop]]:-outline-offset-1 [&_[data-tree-drop]]:outline-(--sc-focus-ring)"
					data-files-tree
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
						const target = id.startsWith("dir:")
							? entryPath(id)
							: id.startsWith("file:")
								? parentOf(entryPath(id))
								: "";
						void moveTo(dropped, target);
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
					const entries = trashing?.filter(entry => stillListed(entry, listed.current));
					setTrashing(null);
					if (entries?.length) void trashEntries(entries);
				}}
				onCancel={() => setTrashing(null)}
			/>
		</div>
	);
}
