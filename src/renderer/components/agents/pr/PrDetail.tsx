/**
 * Pull request detail (Agents › Pull requests): header, body, PR stack, checks, per-file lazy diffs with GitHub viewed
 * marks, and conversation. Hosted forges (GitLab/Gitea/Bitbucket/Azure DevOps) share header, body, checks and diffs.
 */

import { ChevronsDownUp, ChevronsUpDown, GitBranch, GitPullRequest, GitPullRequestDraft } from "lucide-react";
import { type ReactNode, useState } from "react";
import type { GithubStackEntry } from "../../../../shared/github";
import type { RpcPrDetail } from "../../../../shared/rpc-types";
import { DiffView } from "../../../lib/diff";
import { github, useGithubLoad } from "../../../lib/github";
import { useGithubImages } from "../../../lib/github-image";
import { useT } from "../../../lib/i18n";
import { MarkdownRenderer } from "../../../lib/markdown";
import { onGithub, usePrCenterStore } from "../../../stores/pr-center";
import { toastError } from "../../../stores/toast";
import { Badge, Card, DisclosureButton, EmptyState, InlineNotice, ListRow, Skeleton, SkeletonRows } from "../../common";
import { ActionButton, CheckLabel, DiffStat, ErrorEmpty, ExternalOpenButton } from "../shared";
import { PrAutoMergeBadge, PrEditButton, PrMergeButton, PrMergedWorktree, PrStateButton } from "./PrActions";
import { PrChecks, PrTriage } from "./PrChecks";
import { PrConversation } from "./PrConversation";
import { PeopleFields } from "./PrPeople";

const BODY_COLLAPSE_LINES = 12;
const prStore = () => usePrCenterStore.getState();

export function PrSection(p: {
	title: ReactNode;
	actions?: ReactNode;
	ariaLabel?: string;
	attrs?: Record<string, string | boolean>;
	children: ReactNode;
}) {
	return (
		<section aria-label={p.ariaLabel} className="flex flex-col gap-2" {...p.attrs}>
			<div className="flex flex-wrap items-center gap-2">
				<h3 className="text-sc-md font-semibold text-(--sc-text)">{p.title}</h3>
				{p.actions && <div className="ml-auto flex items-center gap-2">{p.actions}</div>}
			</div>
			{p.children}
		</section>
	);
}

const stackStateKey = (e: GithubStackEntry) =>
	e.state === "MERGED" ? "merged" : e.state === "CLOSED" ? "closed" : e.isDraft ? "draft" : "open";

function PrStack({ number }: { number: number }) {
	const t = useT();
	const entries = useGithubLoad({ op: "pr_stack", number }, String(number)).data ?? [];
	if (entries.length === 0) return null;
	return (
		<PrSection
			ariaLabel={t("prCenter.stack.title")}
			attrs={{ "data-pr-stack": true }}
			title={
				<>
					{t("prCenter.stack.title")}{" "}
					<span className="font-normal text-(--sc-text-muted)">({entries.length})</span>
				</>
			}
		>
			<Card padding="sm">
				<ul className="flex flex-col gap-0.5">
					{[...entries].reverse().map(entry => (
						<li key={entry.number}>
							<ListRow
								description={`${entry.headRefName} → ${entry.baseRefName}`}
								leading={<GitPullRequest aria-hidden />}
								onClick={entry.current ? undefined : () => void prStore().select(entry.number)}
								selected={entry.current}
								size="sm"
								title={`#${entry.number} ${entry.title}`}
								trailing={<Badge size="xs">{t(`prCenter.stack.state.${stackStateKey(entry)}`)}</Badge>}
							/>
						</li>
					))}
				</ul>
			</Card>
		</PrSection>
	);
}

function FileRow(p: {
	path: string;
	additions: number;
	deletions: number;
	viewed: boolean | undefined;
	onViewed: (viewed: boolean) => void;
}) {
	const t = useT();
	const expanded = usePrCenterStore(state => state.expandedFiles[p.path]);
	return (
		<li>
			<Card className="overflow-hidden" padding="none">
				<div className="flex items-center">
					<DisclosureButton
						className="min-w-0 flex-1 px-3 py-2 hover:bg-(--sc-hover)"
						onToggle={() => void prStore().toggleFile(p.path)}
						open={expanded !== undefined}
					>
						<span className="min-w-0 flex-1 truncate font-mono text-sc-sm text-(--sc-text)">{p.path}</span>
						<DiffStat additions={p.additions} className="text-sc-xs" deletions={p.deletions} />
					</DisclosureButton>
					{p.viewed !== undefined && (
						<CheckLabel
							aria-label={t("prCenter.files.viewedLabel", { path: p.path })}
							checked={p.viewed}
							className="mx-3 flex shrink-0 items-center gap-1.5 text-sc-md text-(--sc-text-muted)"
							data-pr-file-viewed
							label={t("prCenter.files.viewed")}
							onChange={p.onViewed}
						/>
					)}
				</div>
				{expanded?.phase === "loading" && (
					<div className="border-t border-(--sc-line) px-3 py-2">
						<SkeletonRows label={t("prCenter.diffLoading")} widths={[70, 85, 55]} />
					</div>
				)}
				{expanded?.phase === "error" && (
					<InlineNotice
						className="border-t border-(--sc-line) px-3"
						live
						title={t("prCenter.diffFailed")}
						tone="danger"
					/>
				)}
				{expanded?.phase === "ready" && (
					<div className="overflow-x-auto border-t border-(--sc-line) bg-(--sc-surface-sidebar) py-1">
						<DiffView diff={expanded.diff} filePath={p.path} />
					</div>
				)}
			</Card>
		</li>
	);
}

function Files({ detail, onGithub: isGithub }: { detail: RpcPrDetail; onGithub: boolean }) {
	const t = useT();
	const viewedLoad = useGithubLoad(
		isGithub ? { op: "pr_files_viewed", number: detail.number } : null,
		`${isGithub}:${detail.number}`,
	);
	const [marks, setMarks] = useState<Record<string, boolean>>({});
	const expanded = usePrCenterStore(state => Object.keys(state.expandedFiles).length);
	const known = new Map((viewedLoad.data?.files ?? []).map(file => [file.path, file.state === "VIEWED"]));
	const viewedOf = (path: string) => marks[path] ?? known.get(path);
	const viewedCount = detail.files.filter(file => viewedOf(file.path)).length;
	const mark = async (path: string, viewed: boolean) => {
		const id = viewedLoad.data?.id || detail.id;
		if (!id) return;
		setMarks(cur => ({ ...cur, [path]: viewed }));
		try {
			await github({ op: "pr_file_viewed", pullRequestId: id, path, viewed });
		} catch (error) {
			setMarks(({ [path]: _, ...rest }) => rest);
			toastError({ title: t("prCenter.files.viewedFailed"), error });
		}
	};
	const allOpen = expanded >= detail.files.length && detail.files.length > 0;
	return (
		<PrSection
			actions={
				<>
					{isGithub && viewedLoad.data && (
						<span className="text-sc-xs tabular-nums text-(--sc-text-muted)" data-pr-viewed-count>
							{t("prCenter.files.viewedCount", {
								count: String(viewedCount),
								total: String(detail.files.length),
							})}
						</span>
					)}
					{detail.files.length > 1 && (
						<ActionButton
							icon={allOpen ? <ChevronsDownUp /> : <ChevronsUpDown />}
							onClick={() => (allOpen ? prStore().collapseAll() : void prStore().expandAll())}
							variant="ghost"
						>
							{t(allOpen ? "prCenter.files.collapseAll" : "prCenter.files.expandAll")}
						</ActionButton>
					)}
				</>
			}
			title={t("prCenter.section.files", { count: String(detail.files.length) })}
		>
			<ul className="flex flex-col gap-2">
				{detail.files.map(file => (
					<FileRow
						additions={file.additions}
						deletions={file.deletions}
						key={file.path}
						onViewed={viewed => void mark(file.path, viewed)}
						path={file.path}
						viewed={isGithub && viewedLoad.data ? Boolean(viewedOf(file.path)) : undefined}
					/>
				))}
			</ul>
		</PrSection>
	);
}

function Body({ body, images, collapsible }: { body: string; images?: Record<string, string>; collapsible: boolean }) {
	const t = useT();
	const [expanded, setExpanded] = useState(false);
	const shown = useGithubImages(body, images);
	if (!body.trim()) return null;
	const lines = shown.split("\n");
	const canCollapse = collapsible && lines.length > BODY_COLLAPSE_LINES;
	return (
		<PrSection title={t("prCenter.section.body")}>
			<div className="text-sc-lg">
				<MarkdownRenderer
					content={expanded || !canCollapse ? shown : lines.slice(0, BODY_COLLAPSE_LINES).join("\n")}
				/>
			</div>
			{canCollapse && (
				<div>
					<ActionButton aria-expanded={expanded} onClick={() => setExpanded(open => !open)} variant="ghost">
						{expanded
							? t("prCenter.collapse")
							: t("prCenter.expand", { count: String(lines.length - BODY_COLLAPSE_LINES) })}
					</ActionButton>
				</div>
			)}
		</PrSection>
	);
}

function Loaded({ detail, onGithub: isGithub }: { detail: RpcPrDetail; onGithub: boolean }) {
	const t = useT();
	const conversation = useGithubLoad(
		isGithub ? { op: "pr_conversation", number: detail.number } : null,
		`${isGithub}:${detail.number}`,
	);
	const open = !detail.state || detail.state === "OPEN";
	const unresolved = conversation.data ? conversation.data.threads.filter(thread => !thread.isResolved).length : null;
	return (
		<article
			className="mx-auto flex max-w-4xl flex-col gap-8 px-6 py-6 min-[1280px]:px-10"
			data-pr-detail
			{...(isGithub ? {} : { "data-pr-hosted": true })}
		>
			<header className="flex flex-col gap-3">
				<div className="flex items-start gap-3">
					{detail.isDraft ? (
						<GitPullRequestDraft
							aria-hidden
							className="mt-1 size-(--sc-icon-md) shrink-0 text-(--sc-text-muted)"
						/>
					) : (
						<GitPullRequest aria-hidden className="mt-1 size-(--sc-icon-md) shrink-0 text-(--sc-success)" />
					)}
					<h2 className="min-w-0 flex-1 text-sc-xl font-semibold text-(--sc-text)">
						{detail.title} <span className="font-normal text-(--sc-text-muted)">#{detail.number}</span>
					</h2>
					{detail.isDraft && <Badge variant="default">{t("prCenter.draft")}</Badge>}
					{isGithub && <PrAutoMergeBadge detail={detail} />}
				</div>
				<div className="flex flex-wrap items-center gap-x-2 gap-y-1 text-sc-sm text-(--sc-text-muted)">
					<span className="text-(--sc-text-secondary)">@{detail.authorLogin}</span>
					{" · "}
					<GitBranch aria-hidden className="size-(--sc-icon-sm) shrink-0" />
					<span className="font-mono">{detail.headRefName}</span>
					{" → "}
					<span className="font-mono">{detail.baseRefName}</span>
					{" · "}
					<DiffStat additions={detail.additions} deletions={detail.deletions} />
					{isGithub && detail.reviewDecision && ` · ${detail.reviewDecision.toLowerCase().replace(/_/g, " ")}`}
				</div>
				{isGithub && <PrTriage detail={detail} unresolved={unresolved} />}
				<div className="flex flex-wrap items-center gap-2">
					{isGithub ? (
						<>
							<ActionButton
								icon={<GitBranch />}
								onClick={() => void prStore().checkout(detail.number)}
								variant="primary"
							>
								{t("prCenter.checkout")}
							</ActionButton>
							<ExternalOpenButton label={t("prCenter.openInBrowser")} url={detail.url} variant="secondary" />
							<PrEditButton detail={detail} />
							<PrMergeButton detail={detail} />
							<PrStateButton detail={detail} />
						</>
					) : (
						<ExternalOpenButton label={t("prCenter.openInBrowser")} url={detail.url} variant="primary" />
					)}
					{detail.state && detail.state !== "OPEN" && (
						<Badge variant={detail.state === "MERGED" ? "success" : "muted"}>
							{t(`prCenter.state.${detail.state.toLowerCase()}`)}
						</Badge>
					)}
				</div>
				{isGithub ? (
					<>
						<PeopleFields
							assignees={detail.assignees ?? []}
							editable={open}
							kind="pr"
							labels={detail.labels ?? []}
							number={detail.number}
							onChanged={() => void prStore().reloadSelected()}
							reviewers={detail.reviewRequests ?? []}
						/>
						<PrMergedWorktree detail={detail} />
					</>
				) : (
					<InlineNotice
						detail={t("prCenter.hosted.actionsDetail")}
						title={t("prCenter.hosted.actions")}
						tone="info"
					/>
				)}
			</header>

			<Body
				body={detail.body}
				collapsible={isGithub}
				images={isGithub ? conversation.data?.bodyImages : undefined}
			/>
			{isGithub && <PrStack number={detail.number} />}
			{detail.checks.length > 0 && <PrChecks agentFix={isGithub} detail={detail} github={isGithub} />}
			<Files detail={detail} onGithub={isGithub} />
			{isGithub && <PrConversation detail={detail} load={conversation} />}
		</article>
	);
}

export function PrDetail() {
	const t = useT();
	const { detail, detailLoading, selected, error, repo } = usePrCenterStore();
	const isGithub = onGithub(repo);

	if (selected === null)
		return (
			<EmptyState
				className="h-full"
				description={t("prCenter.noSelection")}
				icon={<GitPullRequest />}
				title={t("prCenter.noSelectionTitle")}
			/>
		);
	if (!detail && (detailLoading || !error))
		return (
			<div
				aria-label={t("prCenter.loading")}
				className="mx-auto flex max-w-4xl flex-col gap-8 px-6 py-6 min-[1280px]:px-10"
				role="status"
			>
				<div className="flex flex-col gap-2">
					<Skeleton className="h-6 w-3/4" />
					<Skeleton className="h-4 w-1/2" />
					<div className="flex gap-2 pt-1">
						{[0, 1, 2].map(i => (
							<Skeleton className="h-8 w-28 rounded-(--sc-radius-md)" key={i} />
						))}
					</div>
				</div>
				<SkeletonRows label="" widths={[100, 92, 64]} />
				<div className="flex flex-col gap-2">
					{[0, 1, 2, 3].map(i => (
						<Skeleton className="h-9 w-full rounded-(--sc-radius-md)" key={i} />
					))}
				</div>
			</div>
		);
	if (!detail)
		return (
			<ErrorEmpty
				className="h-full"
				error={error}
				onRetry={() => void prStore().select(selected)}
				title={t("prCenter.detailFailed")}
			/>
		);
	return <Loaded detail={detail} key={selected} onGithub={isGithub} />;
}
