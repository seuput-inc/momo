import { Ban, Play, RotateCcw, ScrollText } from "lucide-react";
import { useState } from "react";
import type { GithubRunDetail } from "../../../../shared/github";
import { githubConclusionPassed } from "../../../../shared/github-checks";
import { formatTimeAgo } from "../../../lib/format";
import { github, useGithubLoad } from "../../../lib/github";
import { githubEventLabel } from "../../../lib/github-state";
import { useT } from "../../../lib/i18n";
import { Card, ConfirmDialog, CopyButton, Input, Select } from "../../common";
import { ActionButton, AsyncMasterDetail, DetailArticle, FormModal, LoadSection, RefreshButton } from "../shared";
import { type GithubSectionProps, GithubToolbar, NeedsRepo, RunState, useGithubMutation } from "./shared";

type RunAction = { kind: "rerun"; failedOnly: boolean } | { kind: "cancel" };
const NOTE_TONE = { failure: "text-(--sc-danger)", warning: "text-(--sc-warning)", notice: "text-(--sc-text-muted)" };

export function RunDetail(p: {
	run: GithubRunDetail;
	target: GithubSectionProps["target"];
	onChanged: () => void;
	embedded?: boolean;
}) {
	const { run, target, onChanged, embedded } = p;
	const t = useT();
	const { busy, run: mutate } = useGithubMutation();
	const [confirm, setConfirm] = useState<RunAction | null>(null);
	const [log, setLog] = useState<{ failedOnly: boolean } | null>(null);
	const logLoad = useGithubLoad(
		log ? { ...target, op: "run_log", id: run.id, failedOnly: log.failedOnly } : null,
		`${run.id}|${log?.failedOnly}`,
	);
	const done = run.status === "completed";
	const failed = done && !githubConclusionPassed(run.conclusion);
	const act = (action: RunAction) =>
		void mutate(
			action.kind,
			() =>
				action.kind === "cancel"
					? github({ ...target, op: "run_cancel", id: run.id })
					: github({ ...target, op: "run_rerun", id: run.id, failedOnly: action.failedOnly }),
			{
				success: t(action.kind === "cancel" ? "github.runs.cancelled" : "github.runs.rerunStarted"),
				onSuccess: onChanged,
				onFinally: () => setConfirm(null),
			},
		);
	const isCancel = confirm?.kind === "cancel";
	const confirmLabel = t(
		isCancel ? "github.runs.cancel" : confirm?.failedOnly ? "github.runs.rerunFailed" : "github.runs.rerunAll",
	);
	return (
		<DetailArticle
			actions={
				<>
					{done && (
						<ActionButton
							icon={<RotateCcw />}
							loading={busy === "rerun"}
							onClick={() => setConfirm({ kind: "rerun", failedOnly: false })}
						>
							{t("github.runs.rerunAll")}
						</ActionButton>
					)}
					{failed && (
						<ActionButton icon={<RotateCcw />} onClick={() => setConfirm({ kind: "rerun", failedOnly: true })}>
							{t("github.runs.rerunFailed")}
						</ActionButton>
					)}
					{!done && (
						<ActionButton
							icon={<Ban />}
							loading={busy === "cancel"}
							onClick={() => setConfirm({ kind: "cancel" })}
						>
							{t("github.runs.cancel")}
						</ActionButton>
					)}
					<ActionButton icon={<ScrollText />} onClick={() => setLog({ failedOnly: false })} variant="ghost">
						{t("github.runs.log")}
					</ActionButton>
					{failed && (
						<ActionButton icon={<ScrollText />} onClick={() => setLog({ failedOnly: true })} variant="ghost">
							{t("github.runs.failedLog")}
						</ActionButton>
					)}
				</>
			}
			attrs={{ "data-github-run": run.id }}
			embedded={embedded}
			externalUrl={run.url}
			meta={
				<>
					<span>{run.workflow}</span>
					<span className="font-mono">{run.branch}</span>
					<span data-github-run-event>{githubEventLabel(t, run.event)}</span>
					<span>{formatTimeAgo(run.createdAt)}</span>
				</>
			}
			title={
				<>
					<RunState conclusion={run.conclusion} status={run.status} />
					<span className="min-w-0">{run.title || run.workflow}</span>
				</>
			}
			titleClassName="flex items-center gap-2"
		>
			<section aria-label={t("github.runs.jobs")}>
				<h4 className="mb-2 text-sc-sm font-semibold text-(--sc-text)">{t("github.runs.jobs")}</h4>
				{run.jobs.length === 0 ? (
					<p className="text-sc-sm text-(--sc-text-muted)">{t("github.runs.noJobs")}</p>
				) : (
					<ul className="flex flex-col gap-1">
						{run.jobs.map((job, index) => (
							<li className="flex flex-col gap-1 text-sc-sm text-(--sc-text)" key={`${index}:${job.name}`}>
								<span className="flex items-center gap-2">
									<RunState conclusion={job.conclusion} status={job.status} />
									{job.name}
								</span>
								{(job.annotations ?? []).length > 0 && (
									<ul
										aria-label={t("github.runs.annotations")}
										className="ml-6 flex flex-col gap-1"
										data-github-annotations
									>
										{(job.annotations ?? []).map((note, at) => {
											const level =
												note.level === "failure" || note.level === "warning" ? note.level : "notice";
											return (
												<li className="text-sc-xs" key={`${at}:${note.path}:${note.line}`}>
													<span className={NOTE_TONE[level]}>{t(`github.runs.annotation.${level}`)}</span>
													{note.path && (
														<span className="ml-1.5 font-mono text-(--sc-text-muted)">
															{note.path}
															{note.line ? `:${note.line}` : ""}
														</span>
													)}
													<div className="whitespace-pre-wrap text-(--sc-text-secondary)">
														{note.title ? `${note.title}: ` : ""}
														{note.message}
													</div>
												</li>
											);
										})}
									</ul>
								)}
							</li>
						))}
					</ul>
				)}
			</section>
			{log && (
				<section aria-label={t(log.failedOnly ? "github.runs.failedLog" : "github.runs.log")}>
					<LoadSection hasData={false} load={logLoad} loading={logLoad.loading}>
						{logLoad.data && (
							<>
								{logLoad.data.truncated && (
									<p className="mb-1 text-sc-md text-(--sc-text-muted)">{t("github.runs.logTruncated")}</p>
								)}
								<Card className="relative" padding="none" surface="1">
									<CopyButton
										className="absolute top-1 right-1"
										label={t("github.runs.copyLog")}
										text={logLoad.data.text}
									/>
									<pre
										className="max-h-[60vh] overflow-auto p-3 font-mono text-sc-xs whitespace-pre text-(--sc-text)"
										data-github-log
									>
										{logLoad.data.text || t("github.runs.logEmpty")}
									</pre>
								</Card>
							</>
						)}
					</LoadSection>
				</section>
			)}
			<ConfirmDialog
				busy={busy !== null}
				confirmLabel={confirmLabel}
				consequence={t(isCancel ? "github.runs.cancelConfirm" : "github.runs.rerunConfirm", {
					name: run.title || run.workflow,
				})}
				onCancel={() => setConfirm(null)}
				onConfirm={() => confirm && act(confirm)}
				open={confirm !== null}
				title={t(isCancel ? "github.runs.cancelTitle" : "github.runs.rerunTitle")}
			/>
		</DetailArticle>
	);
}

export function GithubActions({ target, repoName, targetKey }: GithubSectionProps) {
	const t = useT();
	const [workflow, setWorkflow] = useState("");
	const [selected, setSelected] = useState<number | null>(null);
	const [dispatching, setDispatching] = useState(false);
	const [ref, setRef] = useState("");
	const { busy, run } = useGithubMutation();
	const workflows = useGithubLoad(repoName ? { ...target, op: "workflow_list" } : null, targetKey);
	const runs = useGithubLoad(
		repoName ? { ...target, op: "run_list", workflow: workflow || undefined } : null,
		`${targetKey}|${workflow}`,
	);
	const detail = useGithubLoad(
		repoName && selected !== null ? { ...target, op: "run_get", id: selected } : null,
		`${targetKey}|${selected}`,
	);
	if (!repoName) return <NeedsRepo />;
	const chosen = workflows.data?.find(entry => String(entry.id) === workflow);
	return (
		<>
			<GithubToolbar>
				<Select
					aria-label={t("github.runs.workflow")}
					controlSize="sm"
					onChange={e => setWorkflow(e.target.value)}
					options={[
						{ value: "", label: t("github.runs.allWorkflows") },
						...(workflows.data ?? []).map(entry => ({ value: String(entry.id), label: entry.name })),
					]}
					value={workflow}
				/>
				<ActionButton
					disabled={chosen?.state !== "active"}
					icon={<Play />}
					onClick={() => setDispatching(true)}
					title={
						!chosen
							? t("github.runs.pickWorkflow")
							: chosen.state !== "active"
								? t("github.runs.workflowOff")
								: undefined
					}
				>
					{t("github.runs.dispatch")}
				</ActionButton>
				<RefreshButton
					className="ml-auto"
					loading={runs.loading}
					onClick={() => {
						runs.reload();
						detail.reload();
					}}
				/>
			</GithubToolbar>
			<AsyncMasterDetail
				detail={detail}
				emptyLabel={t("github.runs.empty")}
				keyOf={item => item.id}
				label={t("github.runs.list")}
				list={runs}
				onSelect={setSelected}
				renderDetail={(data, reloadBoth) => (
					<RunDetail key={data.id} onChanged={reloadBoth} run={data} target={target} />
				)}
				rowOf={item => ({
					leading: <RunState conclusion={item.conclusion} status={item.status} />,
					title: item.title || item.workflow,
					secondary: (
						<>
							<span className="min-w-0 truncate">{item.workflow}</span>
							<span className="min-w-0 flex-1 truncate font-mono">{item.branch}</span>
							<span className="shrink-0">{formatTimeAgo(item.createdAt)}</span>
						</>
					),
				})}
				rows={runs.data ?? []}
				selected={selected}
			/>
			<FormModal
				busy={busy === "dispatch"}
				formId="github-dispatch"
				onClose={() => setDispatching(false)}
				onSubmit={() => {
					if (!chosen) return;
					const branch = ref.trim();
					void run(
						"dispatch",
						() =>
							github({
								...target,
								op: "workflow_dispatch",
								workflow: String(chosen.id),
								...(branch ? { ref: branch } : {}),
							}),
						{
							success: t("github.runs.dispatched"),
							onSuccess: () => {
								setDispatching(false);
								runs.reload();
							},
						},
					);
				}}
				open={dispatching && chosen !== undefined}
				size="sm"
				submitDisabled={!chosen}
				submitLabel={t("github.runs.dispatchConfirm")}
				title={t("github.runs.dispatchTitle", { name: chosen?.name ?? "" })}
			>
				<p className="text-sc-sm text-(--sc-text-muted)">
					{t("github.runs.dispatchHint", { path: chosen?.path ?? "" })}
				</p>
				<Input
					autoFocus
					hint={t("github.runs.refHint")}
					label={t("github.runs.ref")}
					mono
					onChange={e => setRef(e.target.value)}
					value={ref}
				/>
			</FormModal>
		</>
	);
}
