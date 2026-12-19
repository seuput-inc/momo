import { CircleDot, ExternalLink, GitPullRequest, GitPullRequestArrow } from "lucide-react";
import { type ReactNode, type RefObject, useEffect, useRef, useState } from "react";
import type { GithubItemPeek } from "../../../../shared/github";
import { githubConclusionPassed } from "../../../../shared/github-checks";
import { type GithubItemLink, githubItemLink } from "../../../../shared/session-links";
import { AnsiText, hasAnsi } from "../../../lib/ansi";
import { useFocusedScope } from "../../../lib/focused-scope";
import { cx, resultDetails, resultText } from "../../../lib/format";
import { githubStateLabel } from "../../../lib/github-state";
import { useT } from "../../../lib/i18n";
import { githubPeekKey, peekGithubItem } from "../../../lib/link-peek";
import { isExternalWebUrl, openExternal } from "../../../lib/open-external";
import { openPullRequest } from "../../../lib/open-pull-request";
import { hidden, pollWhileVisible } from "../../../lib/visible-poll";
import { showIssue } from "../../../stores/github-nav";
import { useWorkspaceAccess } from "../../../stores/session-runtime-context";
import { githubItemState, LinkPeek } from "../../chat/LinkPeek";
import { IconButton } from "../../common";
import type { ToolRendererProps } from "../ToolCard";
import { ToolSurface } from "./ToolTextPreview";
import {
	asArray,
	asBoolean,
	asNumber,
	asRecord,
	asString,
	effectiveResult,
	mapDefined,
	ToolColorDot,
	ToolHeader,
	ToolMutedNote,
	type TranslateFn,
	translateOrFallback,
} from "./tool-frame";

/**
 * GitHub wire shape: `{ content: [{ type: "text", text }], details }` where
 * `details` is `GhToolDetails` (packages/coding-agent/src/tools/gh.ts).
 */

interface GhEntity {
	kind: "issue" | "pr" | "unknown";
	number?: number;
	title?: string;
	state?: string;
	url?: string;
	repo?: string;
}

interface GhJob {
	id?: number;
	name: string;
	status?: string;
	conclusion?: string;
	durationSeconds?: number;
}

interface GhRun {
	id?: number;
	label: string;
	branch?: string;
	url?: string;
	jobs: GhJob[];
}

interface GhWatch {
	repo?: string;
	state?: string;
	note?: string;
	runs: GhRun[];
	failedLogs: Array<{ jobName?: string; context: string; tail?: string; available?: boolean }>;
}

const OP_TITLES: Record<string, string> = {
	repo_view: "GitHub Repo",
	file_read: "GitHub File",
	pr_create: "GitHub PR Create",
	pr_checkout: "GitHub PR Checkout",
	pr_push: "GitHub PR Push",
	search_issues: "GitHub Search Issues",
	search_prs: "GitHub Search PRs",
	search_code: "GitHub Search Code",
	search_commits: "GitHub Search Commits",
	search_repos: "GitHub Search Repos",
	run_watch: "GitHub Run Watch",
};

const STATE_COLOR: Record<string, string> = {
	open: "var(--sc-success)",
	closed: "var(--sc-danger)",
	merged: "var(--sc-thinking-high)",
	draft: "var(--sc-text-subtle)",
};

function jobColor(job: GhJob): string {
	if (job.conclusion) return githubConclusionPassed(job.conclusion) ? "var(--sc-success)" : "var(--sc-danger)";
	return job.status === "in_progress" ? "var(--sc-warning)" : "var(--sc-text-subtle)";
}

function parseRun(value: unknown): GhRun | undefined {
	const run = asRecord(value);
	if (!run) return undefined;
	const jobs = mapDefined(run.jobs, item => {
		const jr = asRecord(item);
		const name = asString(jr?.name);
		return jr && name !== undefined
			? {
					id: asNumber(jr.id),
					name,
					status: asString(jr.status),
					conclusion: asString(jr.conclusion),
					durationSeconds: asNumber(jr.durationSeconds),
				}
			: undefined;
	});
	const headSha = asString(run.headSha);
	return {
		id: asNumber(run.id),
		label: asString(run.workflowName) ?? asString(run.displayTitle) ?? "GitHub Actions",
		branch: asString(run.branch) ?? headSha?.slice(0, 7),
		url: asString(run.url),
		jobs,
	};
}

function extractWatch(details: Record<string, unknown> | undefined): GhWatch | undefined {
	const watch = asRecord(details?.watch);
	if (!watch) return undefined;
	const single = parseRun(watch.run);
	const runs = [...(single ? [single] : []), ...mapDefined(watch.runs, parseRun)];
	const failedLogs = mapDefined(watch.failedLogs, item => {
		const fr = asRecord(item);
		if (!fr) return undefined;
		const runNum = asNumber(fr.runId) ?? "?";
		const workflow = asString(fr.workflowName);
		return {
			jobName: asString(fr.jobName),
			context: workflow ? `${workflow}  #${runNum}` : `run #${runNum}`,
			tail: asString(fr.tail),
			available: asBoolean(fr.available),
		};
	});
	return {
		repo: asString(watch.repo),
		state: asString(watch.state),
		note: asString(watch.note),
		runs,
		failedLogs,
	};
}

function extractEntity(
	args: Record<string, unknown>,
	text: string,
	details: Record<string, unknown> | undefined,
): GhEntity {
	const checkout = asRecord(asArray(details?.checkouts)[0]);
	const header = text.match(
		/^#\s+(?:Created\s+|Checked\s+Out\s+)?(Issue|Pull\s+Request)(?:\s+Worktree)?\s+#(\d+)(?::\s*(.+))?$/m,
	);
	const kind: GhEntity["kind"] = header
		? /pull\s+request/i.test(header[1])
			? "pr"
			: "issue"
		: checkout
			? "pr"
			: "unknown";
	const number = header != null ? Number.parseInt(header[2], 10) : asNumber(checkout?.prNumber);
	const title = header?.[3] ? header[3].trim() : text.match(/^Title:\s*(.+)$/m)?.[1]?.trim();
	const state =
		text.match(/^State:\s*(.+)$/m)?.[1]?.trim() ?? asString(details?.conclusion) ?? asString(details?.status);
	const url = text.match(/^URL:\s*(\S+)$/m)?.[1] ?? asString(checkout?.url);
	const repo = asString(details?.repo) ?? asString(args.repo) ?? url?.match(/github\.com\/([^/]+\/[^/]+)/)?.[1];
	return { kind, number, title, state, url, repo };
}

/** A PR or issue state in the tool's own words, else a check or run state's (a conclusion), else GitHub's word. */
function stateLabel(t: TranslateFn, state: string): string {
	return translateOrFallback(t, "tools.github.state", state.toLowerCase(), githubStateLabel(t, state));
}

/** Lines consumed by the entity card, hidden from the body to avoid duplication. */
const ENTITY_LINE_RE =
	/^#\s+(?:Created\s+|Checked\s+Out\s+)?(?:Issue|Pull\s+Request)(?:\s+Worktree)?\s+#\d+|^(?:State|URL):\s*.*$/;

/** How often an open pull request's card reads it again while on screen (Orca's `OPEN_PULL_REQUEST_REFRESH_MS`). */
export const PR_CARD_REFRESH_MS = 60_000;

function entityLink(entity: GhEntity): GithubItemLink | null {
	const fromUrl = entity.url ? githubItemLink(entity.url) : null;
	return fromUrl ?? (entity.repo && entity.number != null ? { repo: entity.repo, number: entity.number } : null);
}

/**
 * An open pull request's fresh title and state while its card is on screen and the window is shown: read as it comes
 * into view, then every minute; once it reads merged or closed it is never read again.
 */
function useLivePullRequest(
	link: GithubItemLink | null,
	toolState: string | undefined,
	cardRef: RefObject<HTMLElement | null>,
): GithubItemPeek | null {
	const [fresh, setFresh] = useState<GithubItemPeek | null>(null);
	const [onScreen, setOnScreen] = useState(typeof IntersectionObserver === "undefined");
	const state = (fresh?.state ?? toolState ?? "").toUpperCase();
	const live = link !== null && state !== "MERGED" && state !== "CLOSED";
	const key = link && githubPeekKey(link);
	const linkRef = useRef(link);
	linkRef.current = link;
	useEffect(() => {
		const card = cardRef.current;
		if (!live || !card || typeof IntersectionObserver === "undefined") return;
		const observer = new IntersectionObserver(([entry]) => setOnScreen(entry?.isIntersecting ?? false));
		observer.observe(card);
		return () => observer.disconnect();
	}, [live, cardRef]);
	// biome-ignore lint/correctness/useExhaustiveDependencies: `key` names the pull request `linkRef` holds.
	useEffect(() => {
		const pr = linkRef.current;
		if (!live || !onScreen || !pr) return;
		const read = () => {
			peekGithubItem(pr, { freshMs: PR_CARD_REFRESH_MS, background: true }).then(setFresh, () => undefined);
		};
		if (!hidden()) read();
		return pollWhileVisible(read, PR_CARD_REFRESH_MS);
	}, [live, onScreen, key]);
	return fresh;
}

const MENTION = /\b([A-Za-z0-9-]+\/[A-Za-z0-9._-]+)#(\d+)\b/g;

/** `owner/repo#n` mentions in a tool's text as links with their card; the rest as it is. */
function withMentions(text: string): ReactNode[] {
	const parts: ReactNode[] = [];
	let last = 0;
	for (const match of text.matchAll(MENTION)) {
		const at = match.index ?? 0;
		const url = `https://github.com/${match[1]}/issues/${match[2]}`;
		parts.push(
			text.slice(last, at),
			<LinkPeek href={url} key={at}>
				<a
					className="text-(--sc-md-link) underline decoration-(--sc-md-link-url)"
					data-github-mention
					href={url}
					onClick={event => {
						event.preventDefault();
						openExternal(url);
					}}
				>
					{match[0]}
				</a>
			</LinkPeek>,
		);
		last = at + match[0].length;
	}
	parts.push(text.slice(last));
	return parts;
}

function GhActionButton({
	className,
	icon,
	label,
	onClick,
	dataAttr,
}: {
	className?: string;
	icon: ReactNode;
	label: string;
	onClick: () => void;
	dataAttr: "data-github-open" | "data-github-pr-center" | "data-github-issue-center";
}) {
	return (
		<IconButton
			{...{ [dataAttr]: true }}
			className={cx("size-(--sc-button-sm)! [&>svg]:size-(--sc-icon-sm)!", className)}
			icon={icon}
			label={label}
			onClick={onClick}
			size="sm"
		/>
	);
}

/** GitHub: op title + entity card (issue/PR) or run-watch jobs; open-external button. */
export function GithubRenderer(props: ToolRendererProps) {
	const { args, isPartial } = props;
	const t = useT();
	const scope = useFocusedScope();
	const workspace = useWorkspaceAccess();
	const cardRef = useRef<HTMLDivElement>(null);
	const effective = effectiveResult(props);
	const details = resultDetails(effective);
	const text = resultText(effective);
	const opTitle = OP_TITLES[asString(args.op) ?? ""] ?? "GitHub";
	const watch = extractWatch(details);
	const entity = extractEntity(args, text, details);
	const url =
		entity.url ??
		watch?.runs.find(r => r.url)?.url ??
		(entity.repo && entity.number != null
			? `https://github.com/${entity.repo}/${entity.kind === "pr" ? "pull" : "issues"}/${entity.number}`
			: undefined);
	const externalUrl = workspace || (url && isExternalWebUrl(url)) ? url : undefined;
	const Icon = entity.kind === "pr" ? GitPullRequest : CircleDot;
	const body = text
		.split("\n")
		.filter(line => !ENTITY_LINE_RE.test(line))
		.join("\n")
		.trim();
	const prLink = workspace && entity.kind === "pr" ? entityLink(entity) : null;
	// An issue on this checkout's gh host opens in Agents › GitHub (an Enterprise one in the browser).
	const issueLink = workspace && entity.kind === "issue" ? entityLink(entity) : null;
	const live = useLivePullRequest(prLink, entity.state, cardRef);
	const title = live?.title ?? entity.title;
	const state = live ? githubItemState(live) : entity.state;

	return (
		<div className="flex flex-col gap-1.5">
			<ToolHeader>
				<Icon
					className="size-(--sc-icon-sm) shrink-0"
					style={{ color: entity.kind === "pr" ? "var(--sc-thinking-high)" : "var(--sc-success)" }}
				/>
				<span className="text-(--sc-text-muted)">{opTitle}</span>
				{entity.repo && <span className="truncate text-(--sc-status-path)">{entity.repo}</span>}
				{watch?.state === "watching" && (
					<span className="ml-auto shrink-0 text-omp-xs text-(--sc-accent)">{t("tools.github.watching")}</span>
				)}
				{externalUrl && entity.number == null && !entity.title && (
					<GhActionButton
						className="ml-auto"
						dataAttr="data-github-open"
						icon={<ExternalLink />}
						label={t("tools.github.openInBrowser")}
						onClick={() => openExternal(externalUrl)}
					/>
				)}
			</ToolHeader>

			{(title || entity.number != null) && (
				<ToolSurface className="flex items-center gap-2 rounded-(--sc-radius-md) py-1.5 font-sans" ref={cardRef}>
					{entity.number != null && (
						<span className="shrink-0 font-mono text-omp-sm font-semibold text-(--sc-text-subtle)">
							#{entity.number}
						</span>
					)}
					<span className="min-w-0 flex-1 truncate text-omp-md font-medium text-(--sc-text)">
						{title ?? t("tools.github.untitled")}
					</span>
					{state && (
						<span
							className="shrink-0 rounded-full px-1.5 py-px text-omp-xxs font-semibold capitalize"
							data-github-state={state.toLowerCase()}
							style={{
								color: STATE_COLOR[state.toLowerCase()] ?? "var(--sc-text-muted)",
								background: "var(--sc-selected)",
							}}
						>
							{stateLabel(t, state)}
						</span>
					)}
					{prLink && externalUrl && (
						<GhActionButton
							dataAttr="data-github-pr-center"
							icon={<GitPullRequestArrow />}
							label={t("linkPeek.openInPrCenter")}
							onClick={() => openPullRequest(scope, prLink, externalUrl)}
						/>
					)}
					{issueLink && !issueLink.host && (
						<GhActionButton
							dataAttr="data-github-issue-center"
							icon={<CircleDot />}
							label={t("tools.github.openInGithubCenter")}
							onClick={() => showIssue(issueLink.repo, issueLink.number)}
						/>
					)}
					{externalUrl && (
						<GhActionButton
							dataAttr="data-github-open"
							icon={<ExternalLink />}
							label={t("tools.github.openInBrowser")}
							onClick={() => openExternal(externalUrl)}
						/>
					)}
				</ToolSurface>
			)}

			{watch && (
				<div className="flex flex-col gap-1">
					{watch.note && <div className="text-omp-xs text-(--sc-text-subtle)">{watch.note}</div>}
					{watch.runs.map((run, ri) => (
						<ToolSurface className="leading-[1.7]" key={run.id ?? ri}>
							<div className="flex items-center gap-2">
								<span className="min-w-0 flex-1 truncate text-(--sc-md-link)">{run.label}</span>
								{run.branch && <span className="shrink-0 text-omp-xs text-(--sc-text)">{run.branch}</span>}
								{run.id != null && (
									<span className="shrink-0 text-omp-xs text-(--sc-text-subtle)">#{run.id}</span>
								)}
							</div>
							{run.jobs.length === 0 && (
								<div className="text-omp-xs text-(--sc-text-subtle)">{t("tools.github.waitingJobs")}</div>
							)}
							{run.jobs.map(job => (
								<div key={job.id ?? job.name} className="flex items-center gap-2">
									<ToolColorDot color={jobColor(job)} />
									<span className="min-w-0 flex-1 truncate text-(--sc-text-muted)">{job.name}</span>
									{job.durationSeconds != null && (
										<span className="shrink-0 text-omp-xs tabular-nums text-(--sc-text-subtle)">
											{t("time.secondsShort", { count: job.durationSeconds })}
										</span>
									)}
								</div>
							))}
						</ToolSurface>
					))}
					{watch.failedLogs.map((log, i) => (
						<div key={i} className="rounded bg-(--sc-tool-error-bg)/40 px-2 py-1">
							<div className="font-mono text-omp-xs text-(--sc-danger)">
								{log.jobName ?? t("tools.github.job")}{" "}
								<span className="text-(--sc-text-subtle)">{log.context}</span>
							</div>
							{log.available && log.tail ? (
								<pre className="mt-0.5 max-h-32 overflow-auto whitespace-pre-wrap font-mono text-omp-xs leading-[1.45] text-(--sc-text-muted)">
									{hasAnsi(log.tail) ? <AnsiText text={log.tail} /> : log.tail}
								</pre>
							) : (
								<div className="text-omp-xs text-(--sc-text-subtle)">{t("tools.github.logUnavailable")}</div>
							)}
						</div>
					))}
				</div>
			)}

			{body && (
				<ToolSurface className="max-h-48 overflow-auto whitespace-pre-wrap py-1.5 leading-[1.45] text-(--sc-tool-output)">
					{withMentions(body)}
				</ToolSurface>
			)}

			{!entity.title && entity.number == null && !watch && !body && (
				<ToolMutedNote>{isPartial ? t("tools.github.querying") : t("tools.github.noEntity")}</ToolMutedNote>
			)}
		</div>
	);
}
