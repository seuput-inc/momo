import {
	ArrowDown,
	ArrowUp,
	CheckCircle2,
	ChevronLeft,
	ChevronRight,
	FolderGit2,
	FolderTree,
	List,
	Pencil,
	RefreshCw,
	Rows3,
	Undo2,
} from "lucide-react";
import { type ReactNode, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { isConflictStatus, stagedState } from "../../../shared/git-status";
import type { RpcGitChanges, RpcGitCompare, RpcGitDiff } from "../../../shared/rpc-types";
import { useFocusedScope } from "../../lib/focused-scope";
import { cx } from "../../lib/format";
import { useT } from "../../lib/i18n";
import type { TabRpc } from "../../lib/tab-rpc";
import { repoRpc, useTabRpc } from "../../lib/tab-rpc";
import { useRuntimeTabId } from "../../stores/session-runtime-context";
import {
	anchorFromEvent,
	Button,
	Checkbox,
	ContextMenu,
	type ContextMenuAnchor,
	CopyButton,
	EmptyState,
	IconButton,
	SearchField,
	SkeletonRows,
} from "../common";
import { NotesShelf, useNotesOwner } from "./notes/ReviewNotes";
import { ChangeCounts, PanelToolbar } from "./PanelChrome";
import { joinPath, unwrapRpc, useCachedRpc } from "./panel-hooks";
import { PanelRetryNotice, useConfirmDialog } from "./panel-primitives";
import { BranchPullRequest } from "./scm/BranchPullRequest";
import { ChangeTree } from "./scm/ChangeTree";
import { CombinedDiff } from "./scm/CombinedDiff";
import { CommitBox } from "./scm/CommitBox";
import { ConflictReview } from "./scm/ConflictReview";
import { changeStarts, DiffBody, parseRepositoryDiff, VirtualRows } from "./scm/DiffLines";
import { NameDialog, type NameRequest } from "./scm/NameDialog";
import { NestedRepositories } from "./scm/NestedRepositories";
import { type ChangeScope, ScopeBar } from "./scm/ScopeBar";
import { SourceControlBar } from "./scm/SourceControlBar";
import {
	ChangedFileRow,
	countDiffLines,
	STICKY_PANEL_BAR,
	SubViewHeader,
	statusName,
	sumDiffCounts,
} from "./scm/scm-ui";
import { parseSubmoduleKey, selectionLabel } from "./scm/submodules";
import { useScmAction } from "./scm/use-scm-action";
import { readFingerprint, useFingerprintWatch } from "./use-repository";
import { EDITABLE_KINDS, FileEditor } from "./viewers/FileEditor";
import { viewerKind } from "./viewers/file-kind";

export { statusName };

type ChangedFile = RpcGitChanges["files"][number];

/**
 * The Changes panel's repository view: source control, changed files (uncommitted or against base),
 * one file's diff with previous/next change, image side-by-side and in-place editing, combined diff,
 * and conflict review while an operation waits.
 */
export function RepositoryChanges({ sourceSelector, repo }: { sourceSelector?: ReactNode; repo?: string }) {
	const t = useT();
	const tabRpc = useTabRpc();
	const rpc = useMemo(() => (repo ? repoRpc(tabRpc, repo) : tabRpc), [tabRpc, repo]);
	const tabId = useRuntimeTabId();
	const [refresh, setRefresh] = useState(0);
	const { device, cwd } = useFocusedScope();
	const place = repo ? `${cwd}#${repo}` : cwd;
	const [scope, setScope] = useState<ChangeScope>("uncommitted");
	const [compare, setCompare] = useState<RpcGitCompare | null | undefined>(undefined);
	const [layout, setLayout] = useState<"list" | "tree">("list");
	const [combined, setCombined] = useState(false);
	const [reviewing, setReviewing] = useState(false);
	const [editing, setEditing] = useState(false);
	const [jump, setJump] = useState<{ line: number; serial: number } | null>(null);
	const [selected, setSelected] = useState("");
	const [query, setQuery] = useState("");
	const [listScroller, setListScroller] = useState<HTMLDivElement | null>(null);
	const [previewScroller, setPreviewScroller] = useState<HTMLDivElement | null>(null);
	const [combinedScroller, setCombinedScroller] = useState<HTMLDivElement | null>(null);
	const [nameRequest, setNameRequest] = useState<NameRequest | null>(null);
	const [menu, setMenu] = useState<{ anchor: ContextMenuAnchor; file: ChangedFile } | null>(null);
	const { owner: notesOwner } = useNotesOwner();
	const { confirm, dialog: confirmDialog } = useConfirmDialog();
	const loadedFingerprint = useRef("");
	const loadedRoot = useRef<{ rpc: TabRpc; root: string | null } | null>(null);
	const loadSeq = useRef(0);
	const reload = useCallback(() => setRefresh(v => v + 1), []);
	const runner = useScmAction(rpc, reload);
	const currentRoot = () => (loadedRoot.current?.rpc === rpc ? loadedRoot.current.root : null);

	const {
		data: changes,
		loading,
		error: changesError,
	} = useCachedRpc<RpcGitChanges>({
		device,
		cacheKey: `scm:changes:${place}`,
		keepOnSameKey: true,
		fetcher: async () => {
			const seq = ++loadSeq.current;
			const fp = await readFingerprint(rpc, currentRoot());
			if (seq === loadSeq.current) loadedFingerprint.current = fp ?? "";
			const [data, read] = await Promise.all([
				unwrapRpc<RpcGitChanges>(rpc.getGitChanges(), t("rpc.failed")),
				scope === "base"
					? unwrapRpc<RpcGitCompare | null>(rpc.command({ type: "get_git_compare" }), t("rpc.failed"))
					: Promise.resolve(undefined),
			]);
			if (seq === loadSeq.current) {
				loadedRoot.current = { rpc, root: data.root };
				const listedFiles = read !== undefined ? (read?.files ?? []) : data.files;
				if (read !== undefined) setCompare(read);
				setSelected(prev =>
					listedFiles.some(file => file.path === (parseSubmoduleKey(prev)?.submodule ?? prev)) ? prev : "",
				);
			}
			return data;
		},
		deps: [rpc, refresh, scope],
	});

	useFingerprintWatch(rpc, currentRoot, fp => {
		if (fp !== null && fp !== loadedFingerprint.current) reload();
	});

	// biome-ignore lint/correctness/useExhaustiveDependencies: reset editor/jump whenever selection or checkout switches.
	useEffect(() => {
		setEditing(false);
		setJump(null);
	}, [rpc, selected]);

	const against = scope === "base" ? (compare?.base ?? undefined) : undefined;
	const { data: preview, error: previewError } = useCachedRpc<RpcGitDiff>({
		enabled: selected !== "",
		device,
		cacheKey: selected ? `scm:diff:${place}:${against ?? ""}:${selected}` : undefined,
		persist: false,
		keepOnSameKey: true,
		fetcher: () => {
			const inner = parseSubmoduleKey(selected);
			const call = inner
				? rpc.command({
						type: "get_git_submodule_diff",
						submodule: inner.submodule,
						path: inner.path,
						pointer: inner.pointer,
						...(against ? { against } : {}),
					})
				: rpc.getGitDiff(selected, against);
			return unwrapRpc<RpcGitDiff>(call, t("rpc.failed"));
		},
		deps: [rpc, selected, refresh, against],
	});

	const error = changesError ?? (selected ? previewError : null);
	const listed = scope === "base" ? (compare?.files ?? []) : (changes?.files ?? []);
	const files = listed.filter(file => file.path.toLocaleLowerCase().includes(query.toLocaleLowerCase()));
	const current = listed.find(file => file.path === selected);
	const position = files.findIndex(file => file.path === selected);
	const totals = sumDiffCounts(listed);
	const editable = scope === "uncommitted";
	const staged = changes?.files.filter(f => stagedState(f.status) !== "none").length ?? 0;
	const fullyStaged = changes?.files.filter(f => stagedState(f.status) === "all").length ?? 0;
	const conflicts = changes?.files.filter(f => isConflictStatus(f.status)).length ?? 0;
	const head = changes?.head;
	const scmBusy = runner.busy !== null;
	const lines = useMemo(() => parseRepositoryDiff(preview?.diff ?? ""), [preview]);
	const starts = useMemo(() => changeStarts(lines), [lines]);
	const previewCounts = useMemo(() => countDiffLines(lines), [lines]);
	const root = (scope === "base" ? compare?.root : changes?.root) ?? changes?.root ?? null;
	const kind = selected && !parseSubmoduleKey(selected) ? viewerKind(selected) : null;
	const canEdit =
		preview?.kind === "text" && kind !== null && EDITABLE_KINDS[kind] === true && !current?.status.includes("D");

	const showChange = (step: 1 | -1) => {
		const at = jump?.line ?? -1;
		const target = step === 1 ? starts.find(s => s > at) : [...starts].reverse().find(s => s < (jump ? at : 0));
		if (target !== undefined) setJump({ line: target, serial: (jump?.serial ?? 0) + 1 });
	};
	const setStaged = (paths: string[] | "all", stage: boolean) =>
		void runner.run(
			stage ? "stage" : "unstage",
			stage ? { type: "git_stage", paths } : { type: "git_unstage", paths },
			{ failure: t(stage ? "scm.stageFailed" : "scm.unstageFailed") },
		);
	const askDiscard = (paths: string[]) =>
		confirm({
			title: t(paths.length === 1 ? "scm.discardTitle" : "scm.discardAllTitle"),
			body:
				paths.length === 1
					? t("scm.discardBody", { path: paths[0] ?? "" })
					: t("scm.discardAllBody", { count: paths.length }),
			consequence: t("scm.discardWarning"),
			confirmLabel: t("scm.discard"),
			onConfirm: () => {
				if (paths.includes(selected)) setSelected("");
				void runner.run("discard", { type: "git_discard", paths }, { failure: t("scm.discardFailed") });
			},
		});

	const allChecked = changes !== null && changes.files.length > 0 && fullyStaged === changes.files.length;
	const reviewOpen = reviewing && head?.operation != null;
	if (changes && !changes.isRepo && !repo)
		return (
			<div className="omp-changes flex min-h-0 flex-1 flex-col">
				{sourceSelector && <PanelToolbar>{sourceSelector}</PanelToolbar>}
				<NestedRepositories rpc={rpc} section={nested => <RepositoryChanges repo={nested} />} />
			</div>
		);
	const openFile = (path: string) => {
		setCombined(false);
		setSelected(path);
	};
	return (
		<div className="omp-changes flex min-h-0 flex-1 flex-col" data-repo={repo}>
			<div className="omp-changes-top flex shrink-0 flex-col">
				<PanelToolbar>
					{sourceSelector}
					{changes?.isRepo &&
						(editable && changes.files.length > 0 ? (
							<label
								data-check-label
								className="ml-auto flex min-w-0 items-center gap-2 text-sc-xs text-(--sc-text-muted)"
							>
								<Checkbox
									aria-checked={allChecked ? "true" : staged > 0 ? "mixed" : "false"}
									checked={allChecked}
									disabled={scmBusy}
									indeterminate={!allChecked && staged > 0}
									onChange={() => setStaged("all", !allChecked)}
								/>
								<span>{t("scm.stagedSummary", { staged, total: changes.files.length })}</span>
							</label>
						) : (
							<span className="ml-auto text-sc-xs text-(--sc-text-muted)">
								{t("diffPanel.repositorySummary", { count: listed.length })}
							</span>
						))}
					{listed.some(f => f.added !== undefined) && (
						<>
							<span aria-hidden className="text-(--sc-text-subtle)">
								·
							</span>
							<ChangeCounts {...totals} />
						</>
					)}
					<IconButton
						className="ml-auto"
						icon={<RefreshCw />}
						label={t("common.refresh")}
						loading={loading}
						onClick={reload}
						size="sm"
					/>
					{changes?.truncated && (
						<span className="text-sc-xs text-(--sc-text-muted)" role="status">
							{t("diffPanel.listLimited")}
						</span>
					)}
				</PanelToolbar>
				{changes?.isRepo && head && (
					<>
						<SourceControlBar
							conflicts={conflicts}
							head={head}
							onReview={() => setReviewing(true)}
							requestName={setNameRequest}
							rpc={rpc}
							runner={runner}
						/>
						<ScopeBar
							compare={compare}
							head={head}
							onScope={next => {
								setScope(next);
								setSelected("");
								if (next === "uncommitted") setCompare(undefined);
							}}
							rpc={rpc}
							runner={runner}
							scope={scope}
						/>
					</>
				)}
				{changes?.isRepo && head?.branch && <BranchPullRequest branch={head.branch} />}
				{error && (
					<PanelRetryNotice className="px-3" detail={error} onRetry={reload} title={t("diffPanel.loadFailed")} />
				)}
				<NotesShelf onOpen={note => note.anchor.kind === "diff" && openFile(note.anchor.path)} />
				{changes?.isRepo && head && editable && !selected && !combined && !reviewOpen && (
					<CommitBox branch={head.branch} conflicts={conflicts} rpc={rpc} runner={runner} staged={staged} />
				)}
			</div>
			{!changes && !error ? (
				<SkeletonRows className="px-3 py-2" label={t("common.loading")} widths={[56, 70, 48, 64, 52, 60]} />
			) : changes && !changes.isRepo ? (
				<EmptyState icon={<FolderGit2 />} size="sm" title={t("diffPanel.notRepoTitle")} />
			) : reviewOpen && changes && !selected ? (
				<div className="min-h-0 flex-1 overflow-y-auto">
					<SubViewHeader
						backLabel={t("scm.conflicts.close")}
						className="border-b border-(--sc-line)"
						onBack={() => setReviewing(false)}
						title={<span className="font-medium">{t("scm.conflicts.title")}</span>}
					/>
					<ConflictReview
						files={changes.files}
						onOpen={openFile}
						rebase={head?.operation === "rebase"}
						runner={runner}
						stop={`${place}:${head?.operation ?? ""}`}
					/>
				</div>
			) : listed.length === 0 ? (
				<EmptyState
					icon={<CheckCircle2 />}
					size="sm"
					title={scope === "base" && compare === undefined ? t("common.loading") : t("diffPanel.clean")}
				/>
			) : combined && root ? (
				<div className="min-h-0 flex-1 overflow-y-auto" ref={setCombinedScroller}>
					<div>
						<SubViewHeader
							backLabel={t("scm.combined.close")}
							className="border-b border-(--sc-line)"
							onBack={() => setCombined(false)}
							title={<span className="font-medium">{t("scm.combined.title", { count: files.length })}</span>}
						/>
						<CombinedDiff
							against={against}
							files={files}
							notesOwner={notesOwner}
							onOpen={openFile}
							refresh={refresh}
							root={root}
							rpc={rpc}
							scroller={combinedScroller}
						/>
					</div>
				</div>
			) : (
				<div className="omp-changes-body min-h-0 flex-1" data-open={!!selected}>
					<div ref={setListScroller} className="omp-changes-list min-h-0 overflow-y-auto px-2 pb-2">
						<div className={cx(STICKY_PANEL_BAR, "flex items-center gap-1.5 py-1.5")}>
							<div className="min-w-0 flex-1">
								<SearchField
									controlSize="sm"
									label={t("diffPanel.search")}
									onValueChange={setQuery}
									placeholder={t("diffPanel.search")}
									value={query}
								/>
							</div>
							<IconButton
								icon={layout === "list" ? <FolderTree /> : <List />}
								label={t(layout === "list" ? "scm.view.tree" : "scm.view.list")}
								onClick={() => setLayout(v => (v === "list" ? "tree" : "list"))}
								size="sm"
							/>
							<IconButton
								data-combined-toggle
								icon={<Rows3 />}
								label={t("scm.combined.open")}
								onClick={() => {
									setSelected("");
									setCombined(true);
								}}
								size="sm"
							/>
							{editable && (
								<Button
									disabled={scmBusy || changes?.files.length === 0}
									icon={<Undo2 />}
									onClick={() => askDiscard(changes?.files.map(f => f.path) ?? [])}
									size="sm"
									variant="ghost"
								>
									{t("scm.discardAll")}
								</Button>
							)}
						</div>
						{layout === "tree" ? (
							<ChangeTree
								against={against}
								files={files}
								onMenu={editable ? (anchor, file) => setMenu({ anchor, file }) : undefined}
								onSelect={setSelected}
								refresh={refresh}
								rpc={rpc}
								selected={selected}
								statusOf={statusName}
							/>
						) : (
							<div>
								<VirtualRows estimate={30} itemKey={file => file.path} items={files} scroller={listScroller}>
									{file => {
										const state = stagedState(file.status);
										const conflicted = statusName(file) === "conflicted";
										return (
											<div
												className="group flex items-center gap-1"
												data-staged={editable ? state : undefined}
												onContextMenu={event => {
													if (!editable) return;
													event.preventDefault();
													setMenu({ anchor: anchorFromEvent(event), file });
												}}
											>
												{editable && (
													<label
														data-check-label
														data-scm-stage
														className="ml-1 flex h-(--sc-hit-min) w-7 shrink-0 cursor-pointer items-center justify-center"
													>
														<Checkbox
															aria-checked={
																state === "all" ? "true" : state === "partial" ? "mixed" : "false"
															}
															aria-label={t(state === "all" ? "scm.unstageFile" : "scm.stageFile", {
																path: file.path,
															})}
															checked={state === "all"}
															disabled={scmBusy}
															indeterminate={state === "partial"}
															onChange={() => setStaged([file.path], state !== "all")}
														/>
													</label>
												)}
												<ChangedFileRow
													className="min-w-0 flex-1"
													file={file}
													onSelect={() => setSelected(file.path)}
													selected={selected === file.path}
												/>
												{editable && (
													<IconButton
														className="opacity-0 group-focus-within:opacity-100 group-hover:opacity-100 [@media(hover:none)]:opacity-100"
														data-scm-undo
														disabled={scmBusy || conflicted}
														icon={<Undo2 />}
														label={t("scm.discardFile", { path: file.path })}
														onClick={() => askDiscard([file.path])}
														size="sm"
													/>
												)}
											</div>
										);
									}}
								</VirtualRows>
								{files.length === 0 && (
									<EmptyState
										actions={
											<Button onClick={() => setQuery("")} size="sm" variant="secondary">
												{t("common.clear")}
											</Button>
										}
										icon={<FolderGit2 />}
										size="sm"
										title={t("diffPanel.noMatch")}
									/>
								)}
							</div>
						)}
					</div>
					{selected && (
						<div ref={setPreviewScroller} className="omp-changes-preview min-h-0 min-w-0 overflow-y-auto">
							<SubViewHeader
								backLabel={t("diffPanel.back")}
								className="flex-wrap border-b border-(--sc-line)"
								onBack={() => setSelected("")}
								sticky
								title={selectionLabel(selected)}
								titleText={selectionLabel(selected)}
							>
								<ChangeCounts
									added={current?.added ?? (preview?.kind === "text" ? previewCounts.added : undefined)}
									removed={current?.removed ?? (preview?.kind === "text" ? previewCounts.removed : undefined)}
								/>
								{preview?.kind === "text" && !editing && (
									<>
										<IconButton
											data-change-nav="previous"
											disabled={starts.length === 0 || (jump !== null && jump.line <= (starts[0] ?? 0))}
											icon={<ArrowUp />}
											label={t("scm.change.previous")}
											onClick={() => showChange(-1)}
											size="sm"
										/>
										<IconButton
											data-change-nav="next"
											disabled={starts.length === 0 || (jump?.line ?? -1) >= (starts.at(-1) ?? -1)}
											icon={<ArrowDown />}
											label={t("scm.change.next")}
											onClick={() => showChange(1)}
											size="sm"
										/>
									</>
								)}
								<IconButton
									disabled={position <= 0}
									icon={<ChevronLeft />}
									label={t("diffPanel.previous")}
									onClick={() => setSelected(files[position - 1]!.path)}
									size="sm"
								/>
								<IconButton
									disabled={position < 0 || position >= files.length - 1}
									icon={<ChevronRight />}
									label={t("diffPanel.next")}
									onClick={() => setSelected(files[position + 1]!.path)}
									size="sm"
								/>
								{canEdit && root && (
									<IconButton
										data-diff-edit
										icon={<Pencil />}
										label={t(editing ? "scm.edit.done" : "scm.edit.start")}
										onClick={() => setEditing(v => !v)}
										pressed={editing}
										size="sm"
									/>
								)}
								{editable && (
									<IconButton
										disabled={scmBusy || !current || isConflictStatus(current.status)}
										icon={<Undo2 />}
										label={t("scm.revertToHead")}
										onClick={() => askDiscard([selected])}
										size="sm"
									/>
								)}
								<CopyButton disabled={!preview?.diff} label={t("diff.copy")} text={preview?.diff ?? ""} />
							</SubViewHeader>
							{editing && root && kind ? (
								<FileEditor
									diskRevision={refresh}
									kind={kind}
									onDirtyChange={() => {}}
									onSaved={reload}
									path={joinPath(root, selected)}
									tabId={tabId ?? undefined}
								/>
							) : (
								<DiffBody
									diff={preview}
									emptyAsState
									error={error}
									image={
										kind === "image" && root
											? { against, oldPath: current?.oldPath, path: selected, root, rpc }
											: undefined
									}
									jump={jump ?? undefined}
									lines={lines}
									notes={notesOwner ? { owner: notesOwner } : undefined}
									path={selectionLabel(selected)}
									scroller={previewScroller}
								/>
							)}
						</div>
					)}
				</div>
			)}
			{menu && (
				<ContextMenu
					ariaLabel={menu.file.path}
					items={[
						stagedState(menu.file.status) === "all"
							? { id: "unstage", label: t("scm.unstage"), onSelect: () => setStaged([menu.file.path], false) }
							: { id: "stage", label: t("scm.stage"), onSelect: () => setStaged([menu.file.path], true) },
						{ id: "open", label: t("scm.showDiff"), onSelect: () => setSelected(menu.file.path) },
						{
							id: "discard",
							label: t("scm.discard"),
							icon: Undo2,
							danger: true,
							separatorBefore: true,
							disabled: isConflictStatus(menu.file.status),
							onSelect: () => askDiscard([menu.file.path]),
						},
					]}
					onClose={() => setMenu(null)}
					x={menu.anchor.x}
					y={menu.anchor.y}
				/>
			)}
			{confirmDialog}
			<NameDialog onClose={() => setNameRequest(null)} request={nameRequest} />
		</div>
	);
}
