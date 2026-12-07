/**
 * Agents › Pull requests: GitHub / hosted-forge pull requests list, filters, create dialog and detail view.
 */

import {
	CheckCircle2,
	Circle,
	GitPullRequest,
	GitPullRequestDraft,
	ListFilter,
	Plus,
	RefreshCw,
	XCircle,
} from "lucide-react";
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import type { RpcPrListFilter, RpcPrListItem, RpcPrProvider } from "../../../shared/rpc-types";
import { useFocusedScope } from "../../lib/focused-scope";
import { formatTimeAgo } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { selectFocusedTabProject } from "../../lib/workspace-dirs";
import { usePrCenterStore } from "../../stores/pr-center";
import { toastError } from "../../stores/toast";
import { Badge, Banner, EmptyState, ErrorDetail, Input, ListRow, MasterDetail, Popover, SkeletonRows } from "../common";
import { GithubPaused } from "./github/shared";
import { PrCreateDialog } from "./pr/PrActions";
import { PrDetail } from "./pr/PrDetail";
import {
	ActionButton,
	CheckLabel,
	DiffStat,
	ErrorEmpty,
	GithubAuthGate,
	ProbeSkeleton,
	RefreshButton,
	StateTabs,
	StatusGlyph,
} from "./shared";

const LIST_STATES = ["open", "closed", "merged", "all"] as const;
const LIST_VIEWS = ["all", "review", "mine"] as const;
const FILTER_FIELDS = ["author", "label", "assignee"] as const;
const prStore = () => usePrCenterStore.getState();

/** The host a provider id names, as people write it. */
export const PROVIDER_NAMES: Record<RpcPrProvider, string> = {
	github: "GitHub",
	gitlab: "GitLab",
	gitea: "Gitea",
	bitbucket: "Bitbucket",
	"azure-devops": "Azure DevOps",
};

function PrListFilter() {
	const t = useT();
	const anchor = useRef<HTMLButtonElement>(null);
	const filter = usePrCenterStore(state => state.listFilter);
	const [open, setOpen] = useState(false);
	const [draft, setDraft] = useState<RpcPrListFilter>(filter);
	const count = [filter.author, filter.label, filter.assignee, filter.draft].filter(Boolean).length;
	const apply = (next: RpcPrListFilter) => {
		setOpen(false);
		prStore().setListFilter(next);
	};
	return (
		<>
			<ActionButton
				aria-haspopup="dialog"
				icon={<ListFilter />}
				onClick={() => {
					setDraft(filter);
					setOpen(true);
				}}
				ref={anchor}
				variant={count > 0 ? "secondary" : "ghost"}
			>
				{count > 0 ? t("prCenter.filter.count", { count: String(count) }) : t("prCenter.filter.open")}
			</ActionButton>
			<Popover anchorRef={anchor} ariaLabel={t("prCenter.filter.open")} onClose={() => setOpen(false)} open={open}>
				<form
					className="flex w-64 flex-col gap-3"
					onSubmit={e => {
						e.preventDefault();
						apply({
							author: draft.author?.trim() || undefined,
							label: draft.label?.trim() || undefined,
							assignee: draft.assignee?.trim() || undefined,
							draft: draft.draft || undefined,
						});
					}}
				>
					{FILTER_FIELDS.map(field => (
						<Input
							controlSize="sm"
							key={field}
							label={t(`prCenter.filter.${field}`)}
							onChange={e => setDraft(cur => ({ ...cur, [field]: e.target.value }))}
							placeholder={t(`prCenter.filter.${field}Placeholder`)}
							value={draft[field] ?? ""}
						/>
					))}
					<CheckLabel
						checked={Boolean(draft.draft)}
						label={t("prCenter.filter.draft")}
						onChange={checked => setDraft(cur => ({ ...cur, draft: checked }))}
					/>
					<div className="flex justify-end gap-2">
						<ActionButton onClick={() => apply({})} variant="ghost">
							{t("prCenter.filter.clear")}
						</ActionButton>
						<ActionButton type="submit" variant="primary">
							{t("prCenter.filter.apply")}
						</ActionButton>
					</div>
				</form>
			</Popover>
		</>
	);
}

/** CI rollup: failure wins, then pending, then success; nothing reported is neutral. */
function ChecksIcon({ item }: { item: RpcPrListItem }) {
	const t = useT();
	const { success, failure, pending } = item.checks;
	const [Icon, className, key] =
		failure > 0
			? [XCircle, "text-(--sc-danger)", "prCenter.checks.failing"]
			: pending > 0
				? [Circle, "text-(--sc-warning)", "prCenter.checks.pending"]
				: success > 0
					? [CheckCircle2, "text-(--sc-success)", "prCenter.checks.passing"]
					: [Circle, "text-(--sc-text-subtle)", "prCenter.checks.none"];
	return <StatusGlyph className={className} icon={<Icon aria-hidden />} label={t(key)} />;
}

export function PullRequests() {
	const t = useT();
	const { repo, list, listState, listView, listLoading, selected, error, pausedUntil } = usePrCenterStore();
	const [createOpen, setCreateOpen] = useState(false);
	const [probing, setProbing] = useState(false);

	const probe = async () => {
		setProbing(true);
		try {
			await prStore().probe();
		} finally {
			setProbing(false);
		}
	};

	const scope = useFocusedScope();
	// biome-ignore lint/correctness/useExhaustiveDependencies: `scope.id` names the host and folder; `scope` is rebuilt every render
	useLayoutEffect(() => {
		prStore().enter(scope);
		void prStore().probe();
	}, [scope.id]);
	useEffect(() => prStore().watch(), []);

	const retry = (
		<ActionButton
			icon={<RefreshCw />}
			loading={probing}
			onClick={() => void probe()}
			variant={repo?.available === false && repo.reason !== "no_github_remote" ? "secondary" : "primary"}
		>
			{t("prCenter.recheck")}
		</ActionButton>
	);

	if (!repo) {
		if (!error) return <ProbeSkeleton barWidth="w-80" label={t("prCenter.probing")} widths={[70, 56, 64, 48, 60]} />;
		return <ErrorEmpty actions={retry} error={error} icon={<GitPullRequest />} title={t("prCenter.probeFailed")} />;
	}

	if (!repo.available) {
		const { reason } = repo;
		if (reason === "gh_unauthenticated" || reason === "gh_missing")
			return (
				<GithubAuthGate
					icon={<GitPullRequest />}
					onSignedIn={() => void probe()}
					reason={reason}
					recheckAction={retry}
				/>
			);
		const hosted = Boolean(repo.provider && repo.provider !== "github");
		const vars = hosted && repo.provider ? { host: PROVIDER_NAMES[repo.provider] } : undefined;
		return (
			<EmptyState
				actions={
					<>
						{!hosted && reason === "not_a_repo" && (
							<ActionButton
								onClick={() =>
									void selectFocusedTabProject()
										.then(ok => {
											if (ok) void probe();
										})
										.catch(cause => toastError({ title: t("titlebar.openProjectFailed"), error: cause }))
								}
								variant="primary"
							>
								{t("titlebar.openProject")}
							</ActionButton>
						)}
						{retry}
					</>
				}
				description={
					hosted && repo.detail ? (
						<>
							{t(`prCenter.unavailableHint.${reason}`, vars)}
							<span className="mt-1 block text-sc-xs" role="note">
								<ErrorDetail error={repo.detail} />
							</span>
						</>
					) : (
						t(`prCenter.unavailableHint.${reason}`, vars)
					)
				}
				icon={<GitPullRequest />}
				title={t(`prCenter.unavailable.${reason}`, vars)}
			/>
		);
	}

	const github = !repo.provider || repo.provider === "github";
	const createBtn = github && (
		<ActionButton icon={<Plus />} onClick={() => setCreateOpen(true)}>
			{t("prCenter.create")}
		</ActionButton>
	);
	return (
		<div className="flex min-h-0 flex-1 flex-col">
			<div className="flex shrink-0 flex-wrap items-center gap-3 border-b border-(--sc-line) px-6 py-3 min-[1280px]:px-10">
				<span className="min-w-0 truncate font-mono text-sc-sm text-(--sc-text-muted)">{repo.repo}</span>
				{!github && repo.provider && (
					<Badge data-pr-provider={repo.provider} variant="info">
						{PROVIDER_NAMES[repo.provider]}
					</Badge>
				)}
				<StateTabs
					active={listState}
					ariaLabel={t("prCenter.stateFilter")}
					labelFor={state => t(`prCenter.state.${state}`)}
					onChange={state => prStore().setListState(state)}
					values={LIST_STATES}
				/>
				{github && (
					<>
						<StateTabs
							active={listView}
							ariaLabel={t("prCenter.viewFilter")}
							labelFor={view => t(`prCenter.view.${view}`)}
							onChange={view => prStore().setListView(view)}
							values={LIST_VIEWS}
						/>
						<PrListFilter />
					</>
				)}
				<div className="ml-auto flex items-center gap-2">
					<RefreshButton loading={listLoading} onClick={() => void prStore().refresh()} />
					{createBtn}
				</div>
			</div>
			<MasterDetail
				detail={<PrDetail />}
				label={t("prCenter.listLabel")}
				list={
					<>
						{pausedUntil !== null && <GithubPaused className="mb-2" until={pausedUntil} />}
						{error && list.length > 0 && (
							<Banner className="mb-2" live title={t("prCenter.loadFailed")} variant="warning">
								<ErrorDetail error={error} />
							</Banner>
						)}
						{error && list.length === 0 ? (
							<ErrorEmpty
								className="flex-1"
								error={error}
								icon={<GitPullRequest />}
								onRetry={() => void prStore().refresh()}
								size="sm"
								title={t("prCenter.loadFailed")}
							/>
						) : listLoading && list.length === 0 ? (
							<SkeletonRows className="py-1" label={t("prCenter.loading")} widths={[72, 58, 66, 50, 62]} />
						) : list.length === 0 ? (
							pausedUntil === null && <EmptyState actions={createBtn} size="sm" title={t("prCenter.empty")} />
						) : (
							<ul className="flex flex-col gap-0.5">
								{list.map(item => (
									<li key={item.number}>
										<ListRow
											leading={<ChecksIcon item={item} />}
											onClick={() => void prStore().select(item.number)}
											secondary={
												<>
													{item.isDraft && (
														<span className="flex shrink-0 items-center gap-0.5">
															<GitPullRequestDraft aria-hidden className="size-(--sc-icon-sm)" />
															{t("prCenter.draft")}
														</span>
													)}
													<span className="shrink-0 tabular-nums">#{item.number}</span>
													<span className="min-w-0 truncate">{item.authorLogin}</span>
													<span className="min-w-0 flex-1 truncate font-mono">{item.headRefName}</span>
													<DiffStat additions={item.additions} deletions={item.deletions} />
													<span className="shrink-0">{formatTimeAgo(item.updatedAt)}</span>
												</>
											}
											selected={item.number === selected}
											size="sm"
											title={item.title}
											titleLines={2}
										/>
									</li>
								))}
							</ul>
						)}
					</>
				}
				onBack={() => prStore().deselect()}
				open={selected !== null}
			/>
			<PrCreateDialog onClose={() => setCreateOpen(false)} open={createOpen} />
		</div>
	);
}
