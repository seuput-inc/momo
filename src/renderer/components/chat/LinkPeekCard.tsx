/**
 * The body of a link's card (`LinkPeek.tsx`), loaded the first time a card opens so the conversation's first screen
 * carries only the hover wrapper. A GitHub issue or pull request reads `item_peek` and falls back to the page's own
 * words when that fails; any other https page shows its title and description (`webPeek.get`).
 */
import { CheckCircle2, CircleDot, ExternalLink, GitMerge, GitPullRequest, Globe, MessageSquare } from "lucide-react";
import { type GithubItemLink, githubItemLink, peekableWebUrl } from "../../../shared/session-links";
import { cx, formatAgo } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { githubPeekKey, peekGithubItem, peekWebPage, usePeek, webPeekKey } from "../../lib/link-peek";
import { Badge, type BadgeVariant } from "../common";
import { githubItemState, PeekSkeleton } from "./LinkPeek";

const STATE_BADGE: Record<string, BadgeVariant> = {
	open: "success",
	draft: "default",
	merged: "accent",
	closed: "muted",
};

function cleanUrlSummary(rawUrl: string): { host: string; displayUrl: string } {
	try {
		const parsed = new URL(rawUrl);
		const host = parsed.hostname.replace(/^www\./, "");
		const path = parsed.pathname === "/" ? "" : parsed.pathname.replace(/\/+$/, "");
		return { host, displayUrl: `${host}${path}` };
	} catch {
		return { host: rawUrl, displayUrl: rawUrl };
	}
}

function WebPeek({ url }: { url: string }) {
	const t = useT();
	const state = usePeek(webPeekKey(url), () => peekWebPage(url));
	const page = state.status === "ready" ? state.value : null;
	const { host, displayUrl } = cleanUrlSummary(url);
	const siteLabel = page?.siteName?.trim() || host;
	const showDistinctHost = Boolean(page?.siteName && page.siteName.toLowerCase() !== host.toLowerCase());

	return (
		<div className="omp-link-peek-card" data-link-peek="web">
			<div className="omp-link-peek-header">
				<span aria-hidden className="omp-link-peek-favicon">
					<Globe className="size-(--sc-icon-sm)" />
				</span>
				<span className="min-w-0 truncate font-medium text-(--sc-text-secondary)">{siteLabel}</span>
				{showDistinctHost ? (
					<span className="ms-auto min-w-0 truncate text-sc-2xs text-(--sc-text-subtle)">{host}</span>
				) : null}
			</div>
			{state.status === "loading" ? (
				<PeekSkeleton />
			) : page ? (
				<>
					{page.title && (
						<div className="line-clamp-2 text-sc-md font-semibold leading-snug text-(--sc-text)">
							{page.title}
						</div>
					)}
					{page.description && (
						<div className="line-clamp-3 text-sc-xs leading-normal text-(--sc-text-secondary)">
							{page.description}
						</div>
					)}
				</>
			) : (
				<div className="text-sc-xs text-(--sc-text-muted)">{t("linkPeek.noPreview")}</div>
			)}
			<div className="omp-link-peek-footer">
				<span className="min-w-0 truncate font-mono text-sc-2xs text-(--sc-text-subtle)">{displayUrl}</span>
				<ExternalLink aria-hidden className="ms-auto size-(--sc-icon-sm) shrink-0 text-(--sc-text-subtle)" />
			</div>
		</div>
	);
}

function githubStateVisual(isPr: boolean, word: string | null) {
	if (isPr) {
		if (word === "merged") return { Icon: GitMerge, tone: "text-(--sc-accent)" };
		if (word === "open") return { Icon: GitPullRequest, tone: "text-(--sc-success)" };
		return { Icon: GitPullRequest, tone: "text-(--sc-text-muted)" };
	}
	if (word === "closed") return { Icon: CheckCircle2, tone: "text-(--sc-text-muted)" };
	return { Icon: CircleDot, tone: "text-(--sc-success)" };
}

function GithubPeek({ link, href }: { link: GithubItemLink; href: string }) {
	const t = useT();
	const state = usePeek(githubPeekKey(link), () => peekGithubItem(link));
	if (state.status === "failed") {
		const web = peekableWebUrl(href);
		return web ? (
			<WebPeek url={web} />
		) : (
			<div className="text-sc-xs text-(--sc-text-muted)">{t("linkPeek.noPreview")}</div>
		);
	}
	const item = state.status === "ready" ? state.value : null;
	const isPr = item ? item.isPr : /\/pull\//.test(href);
	const word = item ? githubItemState(item) : null;
	const { Icon, tone } = githubStateVisual(isPr, word);
	const updated = item?.updatedAt ? formatAgo(item.updatedAt) : "";
	const authorInitial = item?.author ? item.author.trim().slice(0, 1).toUpperCase() : "";

	return (
		<div className="omp-link-peek-card" data-link-peek="github">
			<div className="omp-link-peek-header">
				<span aria-hidden className={cx("omp-link-peek-favicon", tone)}>
					<Icon className="size-(--sc-icon-sm)" />
				</span>
				<span className="min-w-0 truncate text-(--sc-text-secondary)">
					{link.host ? `${link.host}/` : ""}
					{link.repo}
				</span>
				<span className="omp-link-peek-number font-mono">#{link.number}</span>
				{word && (
					<Badge className="ms-auto shrink-0" size="xs" variant={STATE_BADGE[word] ?? "default"}>
						{t(`tools.github.state.${word}`)}
					</Badge>
				)}
			</div>
			{item ? (
				<>
					<div className="line-clamp-2 text-sc-md font-semibold leading-snug text-(--sc-text)">{item.title}</div>
					<div className="omp-link-peek-footer">
						{item.author ? (
							<span className="inline-flex min-w-0 items-center gap-1.5">
								{authorInitial ? (
									<span aria-hidden className="omp-link-peek-avatar">
										{authorInitial}
									</span>
								) : null}
								<span className="truncate">{t("linkPeek.byAuthor", { author: item.author })}</span>
							</span>
						) : null}
						{updated ? (
							<>
								{item.author ? <span aria-hidden>·</span> : null}
								<span className="shrink-0 tabular-nums">{updated}</span>
							</>
						) : null}
						<span className="ms-auto inline-flex shrink-0 items-center gap-1 tabular-nums">
							<MessageSquare aria-hidden className="size-(--sc-icon-sm) text-(--sc-text-subtle)" />
							{t("linkPeek.comments", { count: item.comments })}
						</span>
					</div>
				</>
			) : (
				<PeekSkeleton />
			)}
		</div>
	);
}

/** The card for `href`: its GitHub item, else its page (LinkPeek only opens one for a link that has either). */
export default function LinkPeekCard({ href }: { href: string }) {
	const github = githubItemLink(href);
	if (github) return <GithubPeek href={href} link={github} />;
	const web = peekableWebUrl(href);
	return web ? <WebPeek url={web} /> : null;
}
