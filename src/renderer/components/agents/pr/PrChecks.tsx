/**
 * A pull request's checks in the PR Center detail: triage strip, Actions run expansion and reruns (GitHub only),
 * and handoff of failed checks to an agent session.
 */
import { CheckCircle2, Circle, ExternalLink, RotateCcw, Sparkles, XCircle } from "lucide-react";
import { useState } from "react";
import { githubConclusionPassed } from "../../../../shared/github-checks";
import type { RpcPrCheck, RpcPrDetail } from "../../../../shared/rpc-types";
import { checkFailed, fixChecksPrompt } from "../../../lib/fix-prompts";
import { github, useGithubLoad } from "../../../lib/github";
import { githubStateLabel } from "../../../lib/github-state";
import { useT } from "../../../lib/i18n";
import { openExternal } from "../../../lib/open-external";
import { usePrCenterStore } from "../../../stores/pr-center";
import { Card, Collapse, DisclosureButton, IconButton } from "../../common";
import { RunDetail } from "../github/GithubActions";
import { ActionButton, LoadSection, useAction } from "../shared";
import { handToPrCheckout } from "./PrActions";
import { PrSection } from "./PrDetail";

/** The Actions run a check belongs to: its details page is `…/actions/runs/<run>/job/<job>`. */
export function checkRunId(url: string | undefined): number | null {
	const found = url ? /\/actions\/runs\/(\d+)(?:\/|$)/.exec(url) : null;
	return found ? Number(found[1]) : null;
}

const running = (check: RpcPrCheck) => !check.conclusion;
const failing = (check: RpcPrCheck) => Boolean(check.conclusion) && !githubConclusionPassed(check.conclusion ?? "");

function CheckIcon({ check }: { check: RpcPrCheck }) {
	const [Icon, tone] =
		check.conclusion && githubConclusionPassed(check.conclusion)
			? [CheckCircle2, "text-(--sc-success)"]
			: check.conclusion
				? [XCircle, "text-(--sc-danger)"]
				: ["IN_PROGRESS", "QUEUED", "PENDING"].includes(check.status)
					? [Circle, "fill-current text-(--sc-warning)"]
					: [Circle, "text-(--sc-text-subtle)"];
	return <Icon aria-hidden className={`size-(--sc-icon-sm) shrink-0 ${tone}`} />;
}

export function PrTriage({ detail, unresolved }: { detail: RpcPrDetail; unresolved: number | null }) {
	const t = useT();
	const items = (
		[
			[detail.checks.filter(failing).length, "text-(--sc-danger)", "prCenter.triage.failing"],
			[detail.checks.filter(running).length, "text-(--sc-warning)", "prCenter.triage.pending"],
			[unresolved ?? 0, "text-(--sc-text-secondary)", "prCenter.triage.unresolved"],
		] as const
	).filter(([count]) => count > 0);
	if (items.length === 0) return null;
	return (
		<p className="flex flex-wrap items-center gap-x-4 gap-y-1 text-sc-sm" data-pr-triage>
			{items.map(([count, cls, key]) => (
				<span className={cls} key={key}>
					{t(key, { count: String(count) })}
				</span>
			))}
		</p>
	);
}

function CheckRun({ runId }: { runId: number }) {
	const load = useGithubLoad({ op: "run_get", id: runId }, String(runId));
	return (
		<LoadSection hasData={false} load={load} loading={load.loading}>
			{load.data && <RunDetail embedded onChanged={load.reload} run={load.data} target={{}} />}
		</LoadSection>
	);
}

function CheckRow({ check, github: onGithub }: { check: RpcPrCheck; github: boolean }) {
	const t = useT();
	const [open, setOpen] = useState(false);
	const runId = onGithub ? checkRunId(check.url) : null;
	const label = (
		<>
			<CheckIcon check={check} />
			<span className="min-w-0 truncate text-(--sc-text)">{check.name}</span>
			{check.workflow && <span className="truncate text-sc-xs text-(--sc-text-muted)">{check.workflow}</span>}
			<span className="ml-auto shrink-0 text-sc-xs text-(--sc-text-muted)">
				{githubStateLabel(t, check.conclusion ?? check.status)}
			</span>
		</>
	);
	if (runId === null)
		return (
			<li className="flex items-center gap-2 px-3 py-2 text-sc-sm" data-pr-check>
				{label}
				{check.url && (
					<IconButton
						icon={<ExternalLink />}
						label={t("prCenter.checks.openDetails", { name: check.name })}
						onClick={() => openExternal(check.url ?? "")}
						size="sm"
					/>
				)}
			</li>
		);
	return (
		<li data-pr-check>
			<DisclosureButton
				className="gap-2 px-3 py-2 text-sc-sm hover:bg-(--sc-hover)"
				onToggle={() => setOpen(!open)}
				open={open}
			>
				{label}
			</DisclosureButton>
			<Collapse open={open}>
				<div className="border-t border-(--sc-line) px-3 py-3">
					<CheckRun runId={runId} />
				</div>
			</Collapse>
		</li>
	);
}

export function PrChecks(p: { detail: RpcPrDetail; github: boolean; agentFix?: boolean }) {
	const { detail, github: onGithub, agentFix = false } = p;
	const t = useT();
	const { busy, run } = useAction<"failed" | "all" | "agent">();
	const runs = (checks: readonly RpcPrCheck[]) =>
		onGithub ? [...new Set(checks.map(c => checkRunId(c.url)).filter((id): id is number => id !== null))] : [];
	const failedRuns = runs(detail.checks.filter(failing));
	const finishedRuns = runs(detail.checks.filter(c => !running(c)));
	const rerun = (which: "failed" | "all") =>
		void run(
			which,
			async () => {
				for (const id of which === "failed" ? failedRuns : finishedRuns)
					await github({ op: "run_rerun", id, failedOnly: which === "failed" });
			},
			{
				errorTitle: t("prCenter.checks.rerunFailed"),
				success: t("prCenter.checks.rerunStarted"),
				onFinally: () => usePrCenterStore.getState().reloadSelected(),
			},
		);
	return (
		<PrSection
			actions={
				<>
					{agentFix && detail.checks.some(checkFailed) && (
						<ActionButton
							disabled={busy !== null}
							icon={<Sparkles />}
							loading={busy === "agent"}
							onClick={() =>
								void run(
									"agent",
									() =>
										handToPrCheckout(detail.number, () =>
											fixChecksPrompt({
												number: detail.number,
												title: detail.title,
												url: detail.url,
												checks: detail.checks,
											}),
										),
									{ errorTitle: t("prCenter.checks.rerunFailed") },
								)
							}
						>
							{t("fixWithAgent.fixChecks")}
						</ActionButton>
					)}
					{failedRuns.length > 0 && (
						<ActionButton
							disabled={busy !== null}
							icon={<RotateCcw />}
							loading={busy === "failed"}
							onClick={() => rerun("failed")}
						>
							{t("prCenter.checks.rerunFailedRuns")}
						</ActionButton>
					)}
					{finishedRuns.length > 0 && (
						<ActionButton
							disabled={busy !== null}
							icon={<RotateCcw />}
							loading={busy === "all"}
							onClick={() => rerun("all")}
							variant="ghost"
						>
							{t("prCenter.checks.rerunAll")}
						</ActionButton>
					)}
				</>
			}
			title={t("prCenter.section.checks", { count: String(detail.checks.length) })}
		>
			<Card padding="none">
				<ul className="flex flex-col divide-y divide-(--sc-line)">
					{detail.checks.map((check, index) => (
						<CheckRow check={check} github={onGithub} key={`${index}:${check.name}`} />
					))}
				</ul>
			</Card>
		</PrSection>
	);
}
