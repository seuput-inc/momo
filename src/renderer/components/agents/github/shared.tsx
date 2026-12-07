import { CheckCircle2, Circle, CircleDot, CirclePause, XCircle } from "lucide-react";
import type { ReactNode } from "react";
import type { GithubTarget } from "../../../../shared/github";
import { formatClock } from "../../../lib/format";
import { githubStateLabel } from "../../../lib/github-state";
import { useT } from "../../../lib/i18n";
import { Banner, EmptyState } from "../../common";
import { StatusGlyph, useAction } from "../shared";

/** What every section works on: the chosen host and repository (`repoName` null = none known yet). */
export interface GithubSectionProps {
	target: GithubTarget;
	/** `OWNER/NAME` shown and acted on; null when the checkout has no GitHub remote and none was named. */
	repoName: string | null;
	/** A key that changes whenever `target` does, for reloading. */
	targetKey: string;
}

/** One mutation at a time per section: toasts `github.actionFailed` on error (and optional success). */
export function useGithubMutation() {
	const t = useT();
	const { busy, run: act } = useAction();
	const run = (
		id: string,
		action: () => Promise<unknown>,
		opts?: string | { failedTitle?: string; success?: string; onSuccess?: () => void; onFinally?: () => void },
	) => {
		const o = typeof opts === "string" ? { success: opts } : (opts ?? {});
		return act(id, action, { ...o, errorTitle: o.failedTitle ?? t("github.actionFailed") });
	};
	return { busy, run };
}

export function GithubToolbar({ children }: { children: ReactNode }) {
	return (
		<div
			className="flex shrink-0 flex-wrap items-center gap-2 border-b border-(--sc-line) px-6 py-2 min-[1280px]:px-10"
			data-github-toolbar
		>
			{children}
		</div>
	);
}

/** Repository sections without a repository: say how to name one. */
export function NeedsRepo() {
	const t = useT();
	return (
		<EmptyState
			className="flex-1"
			description={t("github.needsRepoHint")}
			icon={<CircleDot />}
			size="sm"
			title={t("github.needsRepo")}
		/>
	);
}

/** GitHub holds reads until `until` (`gh_paused`): one quiet line where a failure would show, rows stay under it. */
export function GithubPaused({ until, className }: { until: number; className?: string }) {
	const t = useT();
	return (
		<Banner className={className} compact data-github-paused icon={<CirclePause />} variant="neutral">
			{t("github.pausedUntil", { time: formatClock(until) })}
		</Banner>
	);
}

/** `AsyncSection`'s `notice` for a held read; nothing while reads run. */
export function pausedNotice(until: number | null): ReactNode {
	return until === null ? null : <GithubPaused until={until} />;
}

/** A run or job state: completed runs by conclusion, others by status. */
export function RunState({ status, conclusion }: { status: string; conclusion: string }) {
	const t = useT();
	const [Icon, className, key] =
		status !== "completed"
			? [CircleDot, "text-(--sc-warning)", "github.runs.running"]
			: conclusion === "success"
				? [CheckCircle2, "text-(--sc-success)", "github.runs.success"]
				: conclusion === "failure" || conclusion === "timed_out" || conclusion === "startup_failure"
					? [XCircle, "text-(--sc-danger)", "github.runs.failure"]
					: [Circle, "text-(--sc-text-subtle)", "github.runs.other"];
	return (
		<StatusGlyph
			className={className}
			icon={<Icon aria-hidden />}
			label={t(key, { state: githubStateLabel(t, conclusion) })}
		/>
	);
}
