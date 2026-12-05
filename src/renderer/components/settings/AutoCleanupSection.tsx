/**
 * Settings › Updates & about › This computer › Automatic cleanup (after Orca's Auto cleanup screen, stablyai/orca
 * `src/renderer/src/components/settings/workspace-cleanup/workspace-cleanup-{automatic-section,rule-rows,
 * protection-section}.tsx` at d75eb51c, MIT; re-implemented): whether it is on, what the last run did and when the
 * next one runs, Run rules now, a switch per rule (finished automation and released worker workspaces under Advanced,
 * with Keep workspaces with ignored files and each project's override), and the sentence about branches.
 *
 * The first run after the update only previews: its list shows here, and only once this section showed it does the
 * runner start deleting (`cleanupPreviewSeen`). A deletion is real; nothing is saved (`disk/cleanup-runner.ts`).
 */
import { Broom } from "lucide-react";
import { useCallback, useEffect, useId, useRef, useState } from "react";
import {
	AUTO_CLEANUP_MAX_DAYS,
	AUTO_CLEANUP_MIN_DAYS,
	type AutoCleanupProjectPolicy,
	type AutoCleanupReport,
	type AutoCleanupRuleKey,
	type AutoCleanupRules,
	type AutoCleanupRun,
	anyAutoCleanupRuleOn,
} from "../../../shared/auto-cleanup";
import { basename, formatBytes } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { isImeKeyEvent } from "../../lib/ime";
import { useTimeAgo } from "../../lib/now-tick";
import { toastError } from "../../stores/toast";
import { Badge, Button, InlineNotice, Input, Select, StatusDot } from "../common";
import { SettingsAdvanced, SettingsRow, SettingsSwitchRow } from "./SettingsLayout";

type Translate = ReturnType<typeof useT>;

/** How often the section reads the report again while it is open. */
const REFRESH_MS = 15_000;

function lastRunLine(t: Translate, run: AutoCleanupRun, ago: string): string {
	if (run.error) return t("autoCleanup.status.lastRunFailed", { when: ago, error: run.error });
	if (run.preview)
		return t("autoCleanup.status.lastRunPreview", { when: ago, count: run.counts["would-remove"] ?? 0 });
	const removed = run.counts.removed ?? 0;
	if (removed === 0) return t("autoCleanup.status.lastRunNothing", { when: ago });
	return run.freedBytes > 0
		? t("autoCleanup.status.lastRunFreed", { when: ago, count: removed, size: formatBytes(run.freedBytes) })
		: t("autoCleanup.status.lastRunRemoved", { when: ago, count: removed });
}

/** The rule switches, shared by the global rules and a project's own. */
function RuleRows({
	rules,
	onChange,
	disabled,
	prefix,
}: {
	rules: AutoCleanupRules;
	onChange: (rules: AutoCleanupRules) => void;
	disabled: boolean;
	prefix: string;
}) {
	const t = useT();
	const daysId = useId();
	const [draft, setDraft] = useState<string | null>(null);
	const toggle = (key: AutoCleanupRuleKey, enabled: boolean) =>
		onChange({ ...rules, [key]: { ...rules[key], enabled } });
	const commitDays = () => {
		const typed = draft === null || draft.trim() === "" ? Number.NaN : Number(draft);
		setDraft(null);
		if (!Number.isFinite(typed)) return;
		const afterDays = Math.min(AUTO_CLEANUP_MAX_DAYS, Math.max(AUTO_CLEANUP_MIN_DAYS, Math.round(typed)));
		if (afterDays !== rules.inactive.afterDays) onChange({ ...rules, inactive: { ...rules.inactive, afterDays } });
	};
	const row = (key: AutoCleanupRuleKey, description: string, badge?: string) => (
		<SettingsSwitchRow
			badge={
				badge ? (
					<Badge size="xs" variant="default">
						{badge}
					</Badge>
				) : undefined
			}
			checked={rules[key].enabled}
			description={description}
			disabled={disabled}
			id={`${prefix}-${key}`}
			key={key}
			label={t(`autoCleanup.rule.${key}`)}
			onCheckedChange={enabled => toggle(key, enabled)}
			tipOnly
		/>
	);
	return (
		<>
			{row("merged", t("autoCleanup.rule.mergedDesc"), t("autoCleanup.recommended"))}
			{row("unchanged", t("autoCleanup.rule.unchangedDesc"))}
			{row("inactive", t("autoCleanup.rule.inactiveDesc", { count: rules.inactive.afterDays }))}
			{rules.inactive.enabled && (
				<div className="updates-card-inset px-3.5 py-1 pl-7" data-auto-cleanup-inactive-days>
					<SettingsRow
						control={
							<Input
								disabled={disabled}
								id={daysId}
								max={AUTO_CLEANUP_MAX_DAYS}
								min={AUTO_CLEANUP_MIN_DAYS}
								onBlur={commitDays}
								onChange={event => setDraft(event.target.value)}
								onKeyDown={event => {
									if (isImeKeyEvent(event)) return;
									if (event.key === "Enter") event.currentTarget.blur();
								}}
								step={1}
								type="number"
								value={draft ?? String(rules.inactive.afterDays)}
							/>
						}
						htmlFor={daysId}
						label={t("autoCleanup.rule.inactiveFor")}
					/>
				</div>
			)}
		</>
	);
}

/** The preview the first run after the update made: what it would delete. Showing it opens the gate. */
function PreviewNotice({ run }: { run: AutoCleanupRun }) {
	const t = useT();
	const rows = run.rows.filter(row => row.outcome === "would-remove");
	return (
		<div className="flex flex-col gap-1">
			<InlineNotice title={t("autoCleanup.preview.title")} tone="info" />
			<div className="flex flex-col gap-1 px-1 text-sc-xs text-(--sc-text-secondary)" data-auto-cleanup-preview>
				<p>{t(rows.length > 0 ? "autoCleanup.preview.detail" : "autoCleanup.preview.none")}</p>
				{rows.length > 0 && (
					<ul className="flex flex-col">
						{rows.map(row => (
							<li className="truncate tabular-nums" key={row.path} title={row.path}>
								{t("autoCleanup.preview.row", {
									name: basename(row.path) || row.path,
									reason: t(`autoCleanup.reason.${row.reason ?? "merged"}`),
									size: row.sizeBytes === undefined ? "?" : formatBytes(row.sizeBytes),
								})}
							</li>
						))}
					</ul>
				)}
			</div>
		</div>
	);
}

function ProjectRow({
	project,
	policy,
	rules,
	onChange,
	disabled,
}: {
	project: { path: string; name: string };
	policy: AutoCleanupProjectPolicy | undefined;
	rules: AutoCleanupRules;
	onChange: (policy: AutoCleanupProjectPolicy | null) => void;
	disabled: boolean;
}) {
	const t = useT();
	const id = useId();
	const mode = policy?.mode ?? "global";
	return (
		<SettingsRow
			control={
				<Select
					disabled={disabled}
					id={id}
					onChange={event => {
						const next = event.target.value;
						if (next === "global") onChange(null);
						else if (next === "off") onChange({ mode: "off" });
						else onChange({ mode: "custom", rules: policy?.mode === "custom" ? policy.rules : rules });
					}}
					options={[
						{ value: "global", label: t("autoCleanup.project.global") },
						{ value: "off", label: t("autoCleanup.project.off") },
						{ value: "custom", label: t("autoCleanup.project.custom") },
					]}
					value={mode}
				/>
			}
			htmlFor={id}
			label={project.name}
		>
			{policy?.mode === "custom" && (
				<div className="pl-4" data-auto-cleanup-project-rules={project.path}>
					<RuleRows
						disabled={disabled}
						onChange={next => onChange({ mode: "custom", rules: next })}
						prefix={`auto-cleanup-${project.path}`}
						rules={policy.rules}
					/>
				</div>
			)}
		</SettingsRow>
	);
}

export function AutoCleanupSection() {
	const t = useT();
	const [report, setReport] = useState<AutoCleanupReport | null>(null);
	const [busy, setBusy] = useState(false);
	const seen = useRef<string | null>(null);
	const read = useCallback(async () => {
		if (!window.omp?.sessions?.use) return;
		const next = await window.omp.sessions.use({ autoCleanup: true }).catch(() => null);
		setReport(next);
	}, []);
	useEffect(() => {
		if (!window.omp?.sessions?.use) return;
		void read();
		// A scheduled run, or one another window started, shows here without reopening Settings.
		const timer = setInterval(() => void read(), REFRESH_MS);
		return () => clearInterval(timer);
	}, [read]);
	const act = async (action: Parameters<typeof window.omp.sessions.act>[0]) => {
		setBusy(true);
		const result = await window.omp.sessions.act(action).catch((error: unknown) => ({
			kind: "failed" as const,
			message: String(error),
		}));
		setBusy(false);
		if (result.kind === "autoCleanup") setReport(result.report);
		else if (result.kind === "failed") toastError({ title: t("autoCleanup.failed"), error: result.message });
	};
	// The preview shown is the preview seen: from the next run on, the rules delete.
	const preview = report?.previewPending ?? null;
	useEffect(() => {
		if (!preview || seen.current === preview.id) return;
		seen.current = preview.id;
		void window.omp.sessions.act({ kind: "cleanupPreviewSeen", run: preview.id }).catch(() => undefined);
	}, [preview]);
	const lastRun = report?.runs[0];
	const ago = useTimeAgo(lastRun?.finishedAt ?? 0);
	if (!report) return null;
	const on = anyAutoCleanupRuleOn(report.rules);
	const details: string[] = [];
	if (!on) details.push(t("autoCleanup.offDetail"));
	else if (report.running || busy) details.push(t("autoCleanup.running"));
	else {
		if (lastRun) details.push(lastRunLine(t, lastRun, ago));
		if (report.nextRunAt)
			details.push(
				t("autoCleanup.status.nextRun", {
					minutes: Math.max(1, Math.round((report.nextRunAt - Date.now()) / 60_000)),
				}),
			);
		else if (!report.automatic) details.push(t("autoCleanup.status.manualOnly"));
	}
	const setRules = (rules: AutoCleanupRules) => void act({ kind: "cleanupRules", rules });
	return (
		<div className="divide-y divide-(--sc-line) scroll-mt-4" id="setting-auto-cleanup">
			{/* Compact status header bar: aligned broom icon + title + on/off dot + Run rules now on line 1, run details cleanly beneath. */}
			<div className="bg-(--sc-surface-sidebar) px-3.5 py-2">
				<div className="flex flex-wrap items-center justify-between gap-x-3 gap-y-1">
					<div className="flex min-w-0 flex-1 items-center gap-2">
						<span
							aria-hidden
							className="flex size-(--sc-icon-lg) shrink-0 items-center justify-center text-(--sc-text-muted) [&>svg]:size-(--sc-icon-md)"
						>
							<Broom />
						</span>
						<h4 className="shrink-0 text-sc-md font-medium text-(--sc-text)">{t("autoCleanup.title")}</h4>
						<span className="inline-flex shrink-0 items-center text-sc-xs text-(--sc-text-muted)">
							<StatusDot
								label={on ? t("autoCleanup.on") : t("autoCleanup.off")}
								tone={on ? "success" : "neutral"}
							/>
						</span>
					</div>
					{on && (
						<Button
							className="shrink-0"
							data-auto-cleanup-run-now
							disabled={busy || report.running}
							onClick={() => void act({ kind: "cleanupRunNow" })}
							size="sm"
							variant="secondary"
						>
							{report.running || busy ? t("autoCleanup.runningButton") : t("autoCleanup.runNow")}
						</Button>
					)}
				</div>
				{details.length > 0 && (
					<p
						className="mt-0.5 text-sc-xs tabular-nums break-keep text-(--sc-text-muted)"
						data-auto-cleanup-status
						data-settings-row-detail=""
					>
						{details.join(" · ")}
					</p>
				)}
			</div>
			{preview && (
				<div className="px-3.5 py-2">
					<PreviewNotice run={preview} />
				</div>
			)}
			<RuleRows disabled={busy} onChange={setRules} prefix="auto-cleanup" rules={report.rules} />
			<div className="px-3.5 py-1.5">
				<div className="updates-card-inset">
					<SettingsAdvanced label={t("autoCleanup.advanced")}>
						<p className="text-sc-xs text-(--sc-text-muted)">{t("autoCleanup.advancedDesc")}</p>
						<SettingsSwitchRow
							checked={report.rules.automationRuns.enabled}
							description={t("autoCleanup.rule.automationRunsDesc")}
							disabled={busy}
							id="auto-cleanup-automationRuns"
							label={t("autoCleanup.rule.automationRuns")}
							onCheckedChange={enabled => setRules({ ...report.rules, automationRuns: { enabled } })}
							tipOnly
						/>
						<SettingsSwitchRow
							checked={report.rules.orchestrationWorkers.enabled}
							description={t("autoCleanup.rule.orchestrationWorkersDesc")}
							disabled={busy}
							id="auto-cleanup-orchestrationWorkers"
							label={t("autoCleanup.rule.orchestrationWorkers")}
							onCheckedChange={enabled => setRules({ ...report.rules, orchestrationWorkers: { enabled } })}
							tipOnly
						/>
						<SettingsSwitchRow
							checked={report.rules.keepWhen === "any-local-files"}
							description={t("autoCleanup.keepIgnoredDesc")}
							disabled={busy}
							id="auto-cleanup-keepIgnored"
							label={t("autoCleanup.keepIgnored")}
							onCheckedChange={keep =>
								setRules({ ...report.rules, keepWhen: keep ? "any-local-files" : "uncommitted" })
							}
							tipOnly
						/>
						{report.knownProjects.length > 0 && (
							<div className="flex flex-col" data-auto-cleanup-projects>
								<p className="pt-1 text-sc-xs font-medium text-(--sc-text-secondary)">
									{t("autoCleanup.projects")}
								</p>
								{report.knownProjects.map(project => (
									<ProjectRow
										disabled={busy}
										key={project.path}
										onChange={policy => void act({ kind: "cleanupProject", repo: project.path, policy })}
										policy={report.projects[project.path]}
										project={project}
										rules={report.rules}
									/>
								))}
							</div>
						)}
					</SettingsAdvanced>
				</div>
				<p className="mt-1 text-sc-xs text-(--sc-text-muted)" data-auto-cleanup-branch-note>
					{t("autoCleanup.branchNote")}
				</p>
			</div>
		</div>
	);
}
