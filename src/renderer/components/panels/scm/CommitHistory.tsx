/**
 * Commit history of the session checkout (the Changes panel's "Commits" source): searchable, paged log
 * with branch/tag marks and graph lanes; each commit opens its message, files, per-file diff, and history actions.
 */
import {
	ArrowDown,
	ArrowUp,
	Check,
	Cherry,
	Copy,
	ExternalLink,
	GitBranchPlus,
	GitCommitHorizontal,
	History,
	type LucideIcon,
	MoreHorizontal,
	RefreshCw,
	RotateCcw,
	Tag,
	Trash2,
	Undo2,
} from "lucide-react";
import { type ReactNode, useCallback, useEffect, useMemo, useState } from "react";
import type { RpcCommand, RpcGitCommit, RpcGitCommitDetail, RpcGitDiff, RpcGitLog } from "../../../../shared/rpc-types";
import { errorDetail } from "../../../lib/error-detail";
import { useFocusedScope } from "../../../lib/focused-scope";
import { cx, formatAgo } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { openExternal } from "../../../lib/open-external";
import { useTabRpc } from "../../../lib/tab-rpc";
import { useUiStore } from "../../../stores/ui";
import {
	Button,
	type ContextMenuItem,
	CopyButton,
	EmptyState,
	IconButton,
	ListRow,
	MenuButton,
	SearchField,
	Select,
	SkeletonRows,
} from "../../common";
import { PanelToolbar } from "../PanelChrome";
import { unwrapRpc, useCachedRpc } from "../panel-hooks";
import { PanelRetryNotice, useConfirmDialog } from "../panel-primitives";
import { DiffBody, VirtualRows } from "./DiffLines";
import { type GraphRow, graphLanes } from "./graph-lanes";
import { NameDialog, type NameRequest } from "./NameDialog";
import { ChangedFileRow, STICKY_PANEL_BAR, SubViewHeader } from "./scm-ui";
import { useBranchList } from "./use-branch-list";
import { useScmAction } from "./use-scm-action";

const PAGE = 100;
const LANE_PX = 10;
const MAX_LANES = 8;
const laneX = (column: number) => column * LANE_PX + LANE_PX / 2;
const REF_CHIP =
	"truncate rounded-(--sc-radius-sm) border border-(--sc-line) px-1 text-sc-xs text-(--sc-text-secondary)";
type HistoryCmd = Extract<RpcCommand, { type: "git_history_action" }>;

function RefMarks({ commit }: { commit: RpcGitCommit }) {
	if (commit.refs.length === 0 && commit.tags.length === 0) return null;
	return (
		<span className="flex min-w-0 shrink flex-wrap gap-1">
			{commit.refs.map(ref => (
				<span className={REF_CHIP} key={ref}>
					{ref}
				</span>
			))}
			{commit.tags.map(tag => (
				<span className={cx("flex items-center gap-0.5", REF_CHIP)} key={tag}>
					<Tag aria-hidden className="size-(--sc-icon-sm)" />
					{tag}
				</span>
			))}
		</span>
	);
}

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
	const [branch, setBranch] = useState("");
	const { list: branches } = useBranchList(rpc, true);
	const [refresh, setRefresh] = useState(0);
	const { device, cwd } = useFocusedScope();
	const [selected, setSelected] = useState<string | null>(null);
	const [file, setFile] = useState<string | null>(null);
	const [listScroller, setListScroller] = useState<HTMLDivElement | null>(null);
	const [diffScroller, setDiffScroller] = useState<HTMLDivElement | null>(null);
	const [nameRequest, setNameRequest] = useState<NameRequest | null>(null);
	const { confirm, dialog: confirmDialog } = useConfirmDialog();
	const reload = useCallback(() => setRefresh(v => v + 1), []);
	const runner = useScmAction(rpc, reload);

	const logCmd = (skip?: number): RpcCommand => ({
		type: "git_log",
		limit: PAGE,
		...(skip ? { skip } : {}),
		query: applied || undefined,
		branch: branch || undefined,
	});
	const {
		data: log,
		setData: setLog,
		loading,
		error: logError,
		setError: setLogError,
	} = useCachedRpc<RpcGitLog>({
		device,
		cacheKey: !applied && !branch ? `scm:log:${cwd}` : undefined,
		keepOnSameKey: true,
		fetcher: () => unwrapRpc<RpcGitLog>(rpc.command(logCmd()), t("rpc.failed")),
		deps: [rpc, applied, branch, refresh],
	});

	const focusCommit = useUiStore(state => state.changesFocusCommit);
	useEffect(() => {
		if (!focusCommit || !log) return;
		setSelected(log.commits.find(entry => entry.sha.startsWith(focusCommit))?.sha ?? focusCommit);
		useUiStore.getState().setChangesFocusCommit(null);
	}, [focusCommit, log]);

	useEffect(() => {
		const timer = setTimeout(() => setApplied(query.trim()), 250);
		return () => clearTimeout(timer);
	}, [query]);

	// biome-ignore lint/correctness/useExhaustiveDependencies: clear selected file when switching or refreshing commits.
	useEffect(() => setFile(null), [selected, refresh]);

	const { data: detail, error: detailError } = useCachedRpc<RpcGitCommitDetail>({
		enabled: selected !== null,
		device,
		cacheKey: selected ? `scm:commit:${cwd}:${selected}` : undefined,
		persist: false,
		fetcher: () =>
			unwrapRpc<RpcGitCommitDetail>(rpc.command({ type: "git_commit_detail", sha: selected! }), t("rpc.failed")),
		deps: [rpc, selected, refresh],
	});

	const { data: diff, error: diffError } = useCachedRpc<RpcGitDiff>({
		enabled: selected !== null && file !== null,
		device,
		cacheKey: selected && file ? `scm:cdiff:${cwd}:${selected}:${file}` : undefined,
		persist: false,
		fetcher: () =>
			unwrapRpc<RpcGitDiff>(rpc.command({ type: "git_commit_diff", sha: selected!, path: file! }), t("rpc.failed")),
		deps: [rpc, selected, file],
	});

	const error = logError ?? (selected ? detailError : null) ?? (selected && file ? diffError : null);

	const loadMore = async () => {
		if (!log) return;
		try {
			const page = await unwrapRpc<RpcGitLog>(rpc.command(logCmd(log.commits.length)), t("rpc.failed"));
			setLog(prev => (prev ? { ...page, commits: [...prev.commits, ...page.commits] } : page));
		} catch (cause) {
			setLogError(errorDetail(cause));
		}
	};

	const lanes = useMemo(() => (log && !applied ? graphLanes(log.commits) : null), [log, applied]);
	const columns = Math.min(MAX_LANES, lanes?.reduce((most, row) => Math.max(most, row.width), 1) ?? 1);

	const commitMenu = (commit: RpcGitCommit): ContextMenuItem[] => {
		const runAct = (
			key: string,
			action: HistoryCmd["action"],
			extra?: Partial<Pick<HistoryCmd, "name" | "mode">>,
			success?: string,
		) =>
			void runner.run(
				key,
				{ type: "git_history_action", action, sha: commit.sha, ...extra },
				{ failure: t("scm.history.actionFailed"), success },
			);
		const act = (
			id: string,
			label: string,
			icon: LucideIcon,
			key: string,
			action: HistoryCmd["action"],
			opts: {
				extra?: Partial<Pick<HistoryCmd, "name" | "mode">>;
				success?: string;
				sep?: boolean;
				disabled?: boolean;
			} = {},
		): ContextMenuItem => ({
			id,
			label: t(label),
			icon,
			separatorBefore: opts.sep,
			disabled: opts.disabled,
			onSelect: () => runAct(key, action, opts.extra, opts.success),
		});
		const named = (action: "branch" | "tag", icon: LucideIcon, fieldKey: string): ContextMenuItem => ({
			id: action,
			label: t(`scm.history.${action}`),
			icon,
			onSelect: () =>
				setNameRequest({
					title: t(`scm.history.${action}Title`, { sha: commit.shortSha }),
					label: t(fieldKey),
					submitLabel: t(`scm.history.${action}Submit`),
					onSubmit: name => runAct(action, action, { name }),
				}),
		});
		const index = log?.commits.findIndex(entry => entry.sha === commit.sha) ?? -1;
		const after = !applied && !branch && index > 0 ? log?.commits[index - 1] : undefined;
		const hasChild = after?.parents.length === 1 && after.parents[0] === commit.sha;
		const moved = t("scm.history.moved", { sha: commit.shortSha });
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
			act("checkout", "scm.history.checkout", Check, "checkout", "checkout", {
				sep: true,
				success: t("scm.history.checkedOut", { sha: commit.shortSha }),
			}),
			named("branch", GitBranchPlus, "scm.branch.nameLabel"),
			named("tag", Tag, "scm.history.tagLabel"),
			act("cherry", "scm.history.cherryPick", Cherry, "cherry", "cherry_pick", { sep: true }),
			act("revert", "scm.history.revert", Undo2, "revert", "revert"),
			act("move-later", "scm.history.moveLater", ArrowUp, "move", "move_later", {
				sep: true,
				disabled: !hasChild,
				success: moved,
			}),
			act("move-earlier", "scm.history.moveEarlier", ArrowDown, "move", "move_earlier", {
				disabled: commit.parents.length !== 1,
				success: moved,
			}),
			act("reset-soft", "scm.history.resetSoft", RotateCcw, "reset", "reset", {
				sep: true,
				extra: { mode: "soft" },
			}),
			act("reset-mixed", "scm.history.resetMixed", RotateCcw, "reset", "reset", { extra: { mode: "mixed" } }),
			{
				id: "reset-hard",
				label: t("scm.history.resetHard"),
				icon: RotateCcw,
				danger: true,
				onSelect: () =>
					confirm({
						title: t("scm.history.resetHardTitle"),
						body: t("scm.history.resetHardBody", { sha: commit.shortSha }),
						consequence: t("scm.discardWarning"),
						confirmLabel: t("scm.history.resetHard"),
						onConfirm: () => runAct("reset", "reset", { mode: "hard" }),
					}),
			},
			...commit.tags.map(tag => ({
				id: `untag:${tag}`,
				label: t("scm.history.deleteTag", { tag }),
				icon: Trash2,
				danger: true,
				onSelect: () => runAct("untag", "delete_tag", { name: tag }),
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
				<PanelRetryNotice className="px-3" detail={error} onRetry={reload} title={t("scm.history.loadFailed")} />
			)}
			{!selected ? (
				<div className="min-h-0 flex-1 overflow-y-auto px-3 pb-3" ref={setListScroller}>
					<div className={cx(STICKY_PANEL_BAR, "flex items-center gap-1.5 pt-2 pb-1")}>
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
					{!log && !error ? (
						<SkeletonRows className="py-1" label={t("common.loading")} widths={[74, 58, 68, 46, 62, 54]} />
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
					<SubViewHeader
						backLabel={file ? t("scm.history.backToCommit") : t("scm.history.back")}
						className="py-2"
						onBack={() => (file ? setFile(null) : setSelected(null))}
						sticky
						title={file ?? open?.subject}
						titleText={file ?? open?.subject}
					>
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
					</SubViewHeader>
					{!detail ? (
						!error && (
							<SkeletonRows className="p-3" label={t("common.loading")} widths={[66, 33, 100, 100, 100, 100]} />
						)
					) : file ? (
						<DiffBody diff={diff} error={error} path={file} scroller={diffScroller} />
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
								{detail.files.map(entry => (
									<ChangedFileRow
										file={entry}
										inlineDir
										key={entry.path}
										onSelect={() => setFile(entry.path)}
									/>
								))}
							</div>
						</div>
					)}
				</div>
			)}
			{confirmDialog}
			<NameDialog onClose={() => setNameRequest(null)} request={nameRequest} />
		</div>
	);
}
