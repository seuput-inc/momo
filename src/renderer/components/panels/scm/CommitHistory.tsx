/**
 * Commit history of the session checkout (the Changes panel's "Commits"
 * source): a searchable, paged log with branch and tag marks, filtered to the
 * current branch, every branch or one branch, with graph lanes beside the rows
 * (graph-lanes.ts) while no search narrows it; a commit opens its message,
 * files and per-file diff, and its menu checks it out, branches or tags from
 * it, cherry-picks, reverts, resets, copies the id or opens it on the hosted
 * remote.
 */
import {
	ArrowDown,
	ArrowLeft,
	ArrowUp,
	Check,
	Cherry,
	Copy,
	ExternalLink,
	GitBranchPlus,
	GitCommitHorizontal,
	History,
	MoreHorizontal,
	RefreshCw,
	RotateCcw,
	Tag,
	Trash2,
	Undo2,
} from "lucide-react";
import { type ReactNode, useCallback, useEffect, useMemo, useState } from "react";
import type { RpcGitCommit, RpcGitCommitDetail, RpcGitDiff, RpcGitLog } from "../../../../shared/rpc-types";
import { errorDetail } from "../../../lib/error-detail";
import { useFocusedScope } from "../../../lib/focused-scope";
import { formatAgo } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { lastRead, rememberRead } from "../../../lib/last-read";
import { openExternal } from "../../../lib/open-external";
import { useTabRpc } from "../../../lib/tab-rpc";
import { useUiStore } from "../../../stores/ui";
import {
	Button,
	ConfirmDialog,
	type ContextMenuItem,
	CopyButton,
	EmptyState,
	IconButton,
	InlineNotice,
	ListRow,
	MenuButton,
	SearchField,
	Select,
	Skeleton,
} from "../../common";
import { ChangeCounts, ChangeStatus, type ChangeStatusName, PanelToolbar } from "../PanelChrome";
import { FileIcon } from "../viewers/FileViewer";
import { DiffLines, DiffSkeleton, VirtualRows } from "./DiffLines";
import { type GraphRow, graphLanes } from "./graph-lanes";
import { NameDialog, type NameRequest } from "./NameDialog";
import { parseRepositoryDiff } from "./repository-diff";
import { useBranchList } from "./use-branch-list";
import { useScmAction } from "./use-scm-action";

const PAGE = 100;
/** The history's first visit: two-line commit rows (`estimate`), bars of varied width. */
const COMMIT_SKELETON_WIDTHS = [74, 58, 68, 46, 62, 54] as const;
/** One graph lane's width; lanes past `MAX_LANES` are cut off at the column's edge. */
const LANE_PX = 10;
const MAX_LANES = 8;
const laneX = (column: number) => column * LANE_PX + LANE_PX / 2;

const COMMIT_STATUS: Record<string, ChangeStatusName> = {
	A: "added",
	D: "deleted",
	R: "renamed",
	C: "added",
	M: "modified",
	T: "modified",
};

function RefMarks({ commit }: { commit: RpcGitCommit }) {
	if (commit.refs.length === 0 && commit.tags.length === 0) return null;
	return (
		<span className="flex min-w-0 shrink flex-wrap gap-1">
			{commit.refs.map(ref => (
				<span
					className="truncate rounded-(--sc-radius-sm) border border-(--sc-line) px-1 text-sc-xs text-(--sc-text-secondary)"
					key={ref}
				>
					{ref}
				</span>
			))}
			{commit.tags.map(tag => (
				<span
					className="flex items-center gap-0.5 truncate rounded-(--sc-radius-sm) border border-(--sc-line) px-1 text-sc-xs text-(--sc-text-secondary)"
					key={tag}
				>
					<Tag aria-hidden className="size-(--sc-icon-sm)" />
					{tag}
				</span>
			))}
		</span>
	);
}

/**
 * A row's slice of the graph, as tall as the row: lines into the dot from the top, lanes passing by, lines from the
 * dot to its parents at the bottom (Orca `git-history-graph-svg.tsx:56-244`, straight segments, no ref colours).
 */
function GraphCell({ row, columns }: { row: GraphRow | undefined; columns: number }) {
	if (!row) return null;
	const dot = laneX(row.lane);
	return (
		<div
			className="relative shrink-0 self-stretch text-(--sc-text-muted)"
			data-graph-lanes
			style={{ width: columns * LANE_PX }}
		>
			<svg
				aria-hidden="true"
				className="absolute inset-0 size-full overflow-hidden"
				fill="none"
				stroke="currentColor"
				strokeLinecap="round"
				strokeWidth={1.5}
			>
				{row.into.map(from => (
					<line key={`i${from}`} x1={laneX(from)} x2={dot} y1="0" y2="50%" />
				))}
				{row.through.map(([from, to]) => (
					<line key={`t${from}`} x1={laneX(from)} x2={laneX(to)} y1="0" y2="100%" />
				))}
				{row.out.map(to => (
					<line key={`o${to}`} x1={dot} x2={laneX(to)} y1="50%" y2="100%" />
				))}
				<circle
					className="text-(--sc-text-secondary)"
					cx={dot}
					cy="50%"
					fill={row.merge ? "var(--sc-surface-sidebar)" : "currentColor"}
					r={row.merge ? 4 : 3.5}
				/>
			</svg>
		</div>
	);
}

export function CommitHistory({ sourceSelector }: { sourceSelector?: ReactNode }) {
	const t = useT();
	const rpc = useTabRpc();
	const [query, setQuery] = useState("");
	const [applied, setApplied] = useState("");
	/** "" is the current branch's history (HEAD), "--all" every branch's, else one branch's. */
	const [branch, setBranch] = useState("");
	const { list: branches } = useBranchList(rpc, true);
	const [refresh, setRefresh] = useState(0);
	const { device, cwd } = useFocusedScope();
	// What this checkout's history showed last time paints at the first frame and is read again in place.
	const [log, setLog] = useState<RpcGitLog | null>(() => lastRead<RpcGitLog>(device, `scm:log:${cwd}`) ?? null);
	const [loading, setLoading] = useState(true);
	const [error, setError] = useState<string | null>(null);
	const [selected, setSelected] = useState<string | null>(null);
	const [detail, setDetail] = useState<RpcGitCommitDetail | null>(null);
	const [file, setFile] = useState<string | null>(null);
	const [diff, setDiff] = useState<RpcGitDiff | null>(null);
	const [listScroller, setListScroller] = useState<HTMLDivElement | null>(null);
	const [diffScroller, setDiffScroller] = useState<HTMLDivElement | null>(null);
	const [nameRequest, setNameRequest] = useState<NameRequest | null>(null);
	const [hardReset, setHardReset] = useState<RpcGitCommit | null>(null);
	const reload = useCallback(() => setRefresh(value => value + 1), []);
	const runner = useScmAction(rpc, reload);

	// The Autopilot timeline's sha link: open that commit once the log is here (a short sha resolves against it).
	const focusCommit = useUiStore(state => state.changesFocusCommit);
	useEffect(() => {
		if (!focusCommit || !log) return;
		const match = log.commits.find(entry => entry.sha.startsWith(focusCommit));
		setSelected(match?.sha ?? focusCommit);
		useUiStore.getState().setChangesFocusCommit(null);
	}, [focusCommit, log]);

	// Search applies after a short pause, not per keystroke.
	useEffect(() => {
		const timer = setTimeout(() => setApplied(query.trim()), 250);
		return () => clearTimeout(timer);
	}, [query]);

	// biome-ignore lint/correctness/useExhaustiveDependencies: refresh explicitly reloads the log.
	useEffect(() => {
		let active = true;
		setLoading(true);
		setError(null);
		void rpc
			.command({ type: "git_log", limit: PAGE, query: applied || undefined, branch: branch || undefined })
			.then(response => {
				if (!active) return;
				if (!response.success) throw new Error(response.error ?? t("rpc.failed"));
				const data = response.data as RpcGitLog;
				setLog(data);
				if (applied === "" && branch === "") rememberRead(device, `scm:log:${cwd}`, data);
			})
			.catch(cause => {
				if (active) setError(errorDetail(cause));
			})
			.finally(() => {
				if (active) setLoading(false);
			});
		return () => {
			active = false;
		};
	}, [rpc, applied, branch, refresh, t, device, cwd]);

	// biome-ignore lint/correctness/useExhaustiveDependencies: refresh reloads the open commit too.
	useEffect(() => {
		let active = true;
		const key = `scm:commit:${cwd}:${selected}`;
		setDetail(selected ? (lastRead<RpcGitCommitDetail>(device, key) ?? null) : null);
		setFile(null);
		if (!selected) return;
		void rpc
			.command({ type: "git_commit_detail", sha: selected })
			.then(response => {
				if (!active) return;
				if (!response.success) throw new Error(response.error ?? t("rpc.failed"));
				const data = response.data as RpcGitCommitDetail;
				setDetail(data);
				rememberRead(device, key, data, false);
			})
			.catch(cause => {
				if (active) setError(errorDetail(cause));
			});
		return () => {
			active = false;
		};
	}, [rpc, selected, refresh, t, device, cwd]);

	useEffect(() => {
		let active = true;
		const key = `scm:cdiff:${cwd}:${selected}:${file}`;
		setDiff(selected && file ? (lastRead<RpcGitDiff>(device, key) ?? null) : null);
		if (!selected || !file) return;
		void rpc
			.command({ type: "git_commit_diff", sha: selected, path: file })
			.then(response => {
				if (!active) return;
				if (!response.success) throw new Error(response.error ?? t("rpc.failed"));
				const data = response.data as RpcGitDiff;
				setDiff(data);
				rememberRead(device, key, data, false);
			})
			.catch(cause => {
				if (active) setError(errorDetail(cause));
			});
		return () => {
			active = false;
		};
	}, [rpc, selected, file, t, device, cwd]);

	const loadMore = async () => {
		if (!log) return;
		const response = await rpc
			.command({
				type: "git_log",
				limit: PAGE,
				skip: log.commits.length,
				query: applied || undefined,
				branch: branch || undefined,
			})
			.catch(cause => ({ success: false as const, error: errorDetail(cause) }));
		if (!response.success) {
			setError(response.error ?? t("rpc.failed"));
			return;
		}
		const page = response.data as RpcGitLog;
		setLog(previous => (previous ? { ...page, commits: [...previous.commits, ...page.commits] } : page));
	};

	const lines = useMemo(() => parseRepositoryDiff(diff?.diff ?? ""), [diff]);
	// A search leaves gaps in the history, so only an unsearched log draws its lanes.
	const lanes = useMemo(() => (log && !applied ? graphLanes(log.commits) : null), [log, applied]);
	const columns = Math.min(MAX_LANES, lanes?.reduce((most, row) => Math.max(most, row.width), 1) ?? 1);

	const commitMenu = (commit: RpcGitCommit): ContextMenuItem[] => {
		const action = (key: string, command: Parameters<typeof runner.run>[1], failure: string, success?: string) =>
			void runner.run(key, command, { failure, success });
		// The commit right after this one on the shown line (only the current branch's unsearched log shows it).
		const index = log?.commits.findIndex(entry => entry.sha === commit.sha) ?? -1;
		const after = !applied && !branch && index > 0 ? log?.commits[index - 1] : undefined;
		const hasChild = after?.parents.length === 1 && after.parents[0] === commit.sha;
		const items: ContextMenuItem[] = [
			{
				id: "copy",
				label: t("scm.history.copySha"),
				icon: Copy,
				onSelect: () => void navigator.clipboard.writeText(commit.sha),
			},
		];
		if (log?.commitUrl) {
			const url = log.commitUrl.replace("{sha}", commit.sha);
			items.push({
				id: "remote",
				label: t("scm.history.openRemote"),
				icon: ExternalLink,
				onSelect: () => openExternal(url),
			});
		}
		items.push(
			{
				id: "checkout",
				label: t("scm.history.checkout"),
				icon: Check,
				separatorBefore: true,
				onSelect: () =>
					action(
						"checkout",
						{ type: "git_history_action", action: "checkout", sha: commit.sha },
						t("scm.history.actionFailed"),
						t("scm.history.checkedOut", { sha: commit.shortSha }),
					),
			},
			{
				id: "branch",
				label: t("scm.history.branch"),
				icon: GitBranchPlus,
				onSelect: () =>
					setNameRequest({
						title: t("scm.history.branchTitle", { sha: commit.shortSha }),
						label: t("scm.branch.nameLabel"),
						submitLabel: t("scm.history.branchSubmit"),
						onSubmit: name =>
							action(
								"branch",
								{ type: "git_history_action", action: "branch", sha: commit.sha, name },
								t("scm.history.actionFailed"),
							),
					}),
			},
			{
				id: "tag",
				label: t("scm.history.tag"),
				icon: Tag,
				onSelect: () =>
					setNameRequest({
						title: t("scm.history.tagTitle", { sha: commit.shortSha }),
						label: t("scm.history.tagLabel"),
						submitLabel: t("scm.history.tagSubmit"),
						onSubmit: name =>
							action(
								"tag",
								{ type: "git_history_action", action: "tag", sha: commit.sha, name },
								t("scm.history.actionFailed"),
							),
					}),
			},
			{
				id: "cherry",
				label: t("scm.history.cherryPick"),
				icon: Cherry,
				separatorBefore: true,
				onSelect: () =>
					action(
						"cherry",
						{ type: "git_history_action", action: "cherry_pick", sha: commit.sha },
						t("scm.history.actionFailed"),
					),
			},
			{
				id: "revert",
				label: t("scm.history.revert"),
				icon: Undo2,
				onSelect: () =>
					action(
						"revert",
						{ type: "git_history_action", action: "revert", sha: commit.sha },
						t("scm.history.actionFailed"),
					),
			},
			{
				// C77: the log is newest first, so "later" moves a commit up the list and "earlier" down.
				id: "move-later",
				label: t("scm.history.moveLater"),
				icon: ArrowUp,
				separatorBefore: true,
				disabled: !hasChild,
				onSelect: () =>
					action(
						"move",
						{ type: "git_history_action", action: "move_later", sha: commit.sha },
						t("scm.history.actionFailed"),
						t("scm.history.moved", { sha: commit.shortSha }),
					),
			},
			{
				id: "move-earlier",
				label: t("scm.history.moveEarlier"),
				icon: ArrowDown,
				disabled: commit.parents.length !== 1,
				onSelect: () =>
					action(
						"move",
						{ type: "git_history_action", action: "move_earlier", sha: commit.sha },
						t("scm.history.actionFailed"),
						t("scm.history.moved", { sha: commit.shortSha }),
					),
			},
			{
				id: "reset-soft",
				label: t("scm.history.resetSoft"),
				icon: RotateCcw,
				separatorBefore: true,
				onSelect: () =>
					action(
						"reset",
						{ type: "git_history_action", action: "reset", sha: commit.sha, mode: "soft" },
						t("scm.history.actionFailed"),
					),
			},
			{
				id: "reset-mixed",
				label: t("scm.history.resetMixed"),
				icon: RotateCcw,
				onSelect: () =>
					action(
						"reset",
						{ type: "git_history_action", action: "reset", sha: commit.sha, mode: "mixed" },
						t("scm.history.actionFailed"),
					),
			},
			{
				id: "reset-hard",
				label: t("scm.history.resetHard"),
				icon: RotateCcw,
				danger: true,
				onSelect: () => setHardReset(commit),
			},
			...commit.tags.map(tag => ({
				id: `untag:${tag}`,
				label: t("scm.history.deleteTag", { tag }),
				icon: Trash2,
				danger: true,
				onSelect: () =>
					action(
						"untag",
						{ type: "git_history_action", action: "delete_tag", sha: commit.sha, name: tag },
						t("scm.history.actionFailed"),
					),
			})),
		);
		return items;
	};

	const open = log?.commits.find(commit => commit.sha === selected) ?? detail;

	return (
		<div className="flex min-h-0 flex-1 flex-col" data-commit-history>
			<PanelToolbar>
				{sourceSelector}
				<IconButton
					className="ml-auto"
					icon={<RefreshCw />}
					label={t("common.refresh")}
					loading={loading || runner.busy !== null}
					onClick={reload}
					size="sm"
				/>
			</PanelToolbar>
			{error && (
				<InlineNotice
					action={
						<Button onClick={reload} size="sm" variant="ghost">
							{t("common.retry")}
						</Button>
					}
					className="px-3"
					detail={error}
					live
					title={t("scm.history.loadFailed")}
					tone="danger"
				/>
			)}
			{!selected ? (
				<div className="min-h-0 flex-1 overflow-y-auto px-3 pb-3" ref={setListScroller}>
					<div className="sticky top-0 z-(--sc-z-sticky) flex items-center gap-1.5 bg-(--sc-surface-sidebar) pt-2 pb-1 [[data-sheet-panel]_&]:bg-(--sc-surface-popover)">
						<div className="min-w-0 flex-1">
							<SearchField
								controlSize="sm"
								label={t("scm.history.search")}
								onValueChange={setQuery}
								placeholder={t("scm.history.search")}
								value={query}
							/>
						</div>
						<div className="w-36 shrink-0">
							<Select
								aria-label={t("scm.history.branchFilter")}
								controlSize="sm"
								data-history-branch
								onChange={event => setBranch(event.target.value)}
								options={[
									{ value: "", label: t("scm.history.branchCurrent") },
									{ value: "--all", label: t("scm.history.branchAll") },
									...(branches ?? []).map(entry => ({ value: entry.name, label: entry.name })),
								]}
								value={branch}
							/>
						</div>
					</div>
					{loading && !log ? (
						<div aria-label={t("common.loading")} className="flex flex-col" role="status">
							{COMMIT_SKELETON_WIDTHS.map(width => (
								<div aria-hidden className="flex h-11 flex-col justify-center gap-1.5 px-2.5" key={width}>
									<Skeleton className="h-2.5 rounded-(--sc-radius-full)" style={{ width: `${width}%` }} />
									<Skeleton className="h-2 w-1/3 rounded-(--sc-radius-full)" />
								</div>
							))}
						</div>
					) : log && log.commits.length === 0 ? (
						<EmptyState
							icon={<History />}
							size="sm"
							title={applied ? t("scm.history.noMatch") : t("scm.history.empty")}
						/>
					) : (
						log && (
							<>
								<VirtualRows
									estimate={44}
									itemKey={commit => commit.sha}
									items={log.commits}
									scroller={listScroller}
								>
									{(commit, index) => (
										<div className="flex items-center gap-1">
											{lanes && <GraphCell columns={columns} row={lanes[index]} />}
											<ListRow
												className="min-w-0 flex-1"
												meta={<RefMarks commit={commit} />}
												onClick={() => setSelected(commit.sha)}
												secondary={
													<>
														<span className="shrink-0 font-mono">{commit.shortSha}</span>
														<span className="min-w-0 truncate">{commit.author}</span>
														<span className="ml-auto shrink-0">{formatAgo(commit.date * 1000)}</span>
													</>
												}
												size="sm"
												title={commit.subject}
												titleText={commit.subject}
											/>
											<MenuButton
												align="end"
												disabled={runner.busy !== null}
												icon={<MoreHorizontal />}
												items={commitMenu(commit)}
												label={t("scm.history.actions", { sha: commit.shortSha })}
												size="sm"
											/>
										</div>
									)}
								</VirtualRows>
								{log.more && (
									<div className="flex justify-center pt-2">
										<Button onClick={() => void loadMore()} size="sm" variant="ghost">
											{t("scm.history.loadMore")}
										</Button>
									</div>
								)}
							</>
						)
					)}
				</div>
			) : (
				<div className="min-h-0 flex-1 overflow-y-auto" ref={setDiffScroller}>
					<div className="sticky top-0 z-(--sc-z-sticky) flex items-center gap-1 bg-(--sc-surface-sidebar) px-2 py-2 [[data-sheet-panel]_&]:bg-(--sc-surface-popover)">
						<IconButton
							icon={<ArrowLeft />}
							label={file ? t("scm.history.backToCommit") : t("scm.history.back")}
							onClick={() => (file ? setFile(null) : setSelected(null))}
							size="sm"
						/>
						<span className="min-w-0 flex-1 truncate text-sc-sm" title={file ?? open?.subject}>
							{file ?? open?.subject}
						</span>
						{open && !file && (
							<MenuButton
								align="end"
								disabled={runner.busy !== null}
								icon={<MoreHorizontal />}
								items={commitMenu(open)}
								label={t("scm.history.actions", { sha: open.shortSha })}
								size="sm"
							/>
						)}
						{file && <CopyButton disabled={!diff?.diff} label={t("diff.copy")} text={diff?.diff ?? ""} />}
					</div>
					{!detail ? (
						!error && (
							<div aria-label={t("common.loading")} className="flex flex-col gap-3 p-3" role="status">
								<Skeleton className="h-3 w-2/3" />
								<Skeleton className="h-2.5 w-1/3" />
								{[0, 1, 2, 3].map(index => (
									<Skeleton className="h-6 w-full" key={index} />
								))}
							</div>
						)
					) : file ? (
						!diff ? (
							!error && <DiffSkeleton label={t("common.loading")} />
						) : diff.kind === "text" ? (
							<>
								<DiffLines lines={lines} path={file} scroller={diffScroller} />
								{diff.truncated && (
									<p className="p-3 text-sc-xs text-(--sc-warning)">{t("diffPanel.previewLimited")}</p>
								)}
							</>
						) : (
							<p className="p-3 text-sc-sm text-(--sc-text-muted)">{t(`diffPanel.kind.${diff.kind}`)}</p>
						)
					) : (
						<div className="flex flex-col gap-2 px-3 pb-3">
							<div className="flex flex-wrap items-center gap-2 text-sc-xs text-(--sc-text-muted)">
								<GitCommitHorizontal aria-hidden className="size-(--sc-icon-sm)" />
								<span className="font-mono">{detail.shortSha}</span>
								<CopyButton label={t("scm.history.copySha")} text={detail.sha} />
								<span>{detail.author}</span>
								<span>{formatAgo(detail.date * 1000)}</span>
								<RefMarks commit={detail} />
							</div>
							{detail.body && (
								<p className="whitespace-pre-wrap break-words text-sc-sm text-(--sc-text-secondary)">
									{detail.body}
								</p>
							)}
							<p className="pt-1 text-sc-xs text-(--sc-text-muted)">
								{t("scm.history.files", { count: detail.files.length })}
							</p>
							<div>
								{detail.files.map(entry => {
									const status = COMMIT_STATUS[entry.status] ?? "modified";
									const slash = entry.path.lastIndexOf("/");
									return (
										<ListRow
											key={entry.path}
											leading={
												<FileIcon
													className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-muted)"
													path={entry.path}
												/>
											}
											meta={<ChangeCounts added={entry.added} removed={entry.removed} />}
											onClick={() => setFile(entry.path)}
											size="sm"
											title={
												<>
													{entry.path.slice(slash + 1)}
													{slash >= 0 && (
														<span className="ml-2 text-sc-xs text-(--sc-text-subtle)">
															{entry.path.slice(0, slash)}
														</span>
													)}
													<span className="sr-only">, {t(`diffPanel.status.${status}`)}</span>
												</>
											}
											titleText={entry.oldPath ? `${entry.oldPath} → ${entry.path}` : entry.path}
											trailing={<ChangeStatus status={status} />}
										/>
									);
								})}
							</div>
						</div>
					)}
				</div>
			)}
			<ConfirmDialog
				confirmLabel={t("scm.history.resetHard")}
				consequence={t("scm.discardWarning")}
				onCancel={() => setHardReset(null)}
				onConfirm={() => {
					const target = hardReset;
					setHardReset(null);
					if (target)
						void runner.run(
							"reset",
							{ type: "git_history_action", action: "reset", sha: target.sha, mode: "hard" },
							{ failure: t("scm.history.actionFailed") },
						);
				}}
				open={hardReset !== null}
				title={t("scm.history.resetHardTitle")}
			>
				{t("scm.history.resetHardBody", { sha: hardReset?.shortSha ?? "" })}
			</ConfirmDialog>
			<NameDialog onClose={() => setNameRequest(null)} request={nameRequest} />
		</div>
	);
}
