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
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import {
	AUTO_CLEANUP_MAX_DAYS,
	AUTO_CLEANUP_MIN_DAYS,
	type AutoCleanupProjectPolicy,
	type AutoCleanupRemoval,
	type AutoCleanupReport,
	type AutoCleanupRuleKey,
	type AutoCleanupRules,
	type AutoCleanupRun,
	anyAutoCleanupRuleOn,
} from "../../../shared/auto-cleanup";
import { basename, formatBytes, formatClockFull, uiLocale } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { useTimeAgo } from "../../lib/now-tick";
import { toastError } from "../../stores/toast";
import { Badge, Button, Collapse, DisclosureButton, StatusDot } from "../common";
import {
	SettingsAdvanced,
	SettingsNumberRow,
	SettingsRow,
	SettingsSelectRow,
	SettingsSwitchRow,
} from "./SettingsLayout";
import { type Translate, useAsyncAction } from "./shared";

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
	const toggle = (key: AutoCleanupRuleKey, enabled: boolean) =>
		onChange({ ...rules, [key]: { ...rules[key], enabled } });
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
				<div className="py-1" data-auto-cleanup-inactive-days>
					<SettingsNumberRow
						controlSize="md"
						disabled={disabled}
						inputClassName=""
						inputProps={{ step: 1 }}
						label={t("autoCleanup.rule.inactiveFor")}
						max={AUTO_CLEANUP_MAX_DAYS}
						min={AUTO_CLEANUP_MIN_DAYS}
						onCommit={afterDays => onChange({ ...rules, inactive: { ...rules.inactive, afterDays } })}
						value={rules.inactive.afterDays}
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
			<p className="text-sc-sm font-medium">{t("autoCleanup.preview.title")}</p>
			<div className="flex flex-col gap-1 text-sc-sm text-(--sc-text-secondary)" data-auto-cleanup-preview>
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

const HISTORY_PAGE = 5;

function RemovalRow({ row }: { row: AutoCleanupRemoval }) {
	const t = useT();
	const unknown = t("autoCleanup.history.unknown");
	const na = t("autoCleanup.history.na");
	const branchOnly = !row.path && row.folderRemoved === false && row.branchRemoved === true;
	const noBranch = !row.branch && row.branchRemoved === false && row.folderRemoved === true;
	const outcome = (removed?: boolean) =>
		removed === undefined ? unknown : t(removed ? "autoCleanup.history.deleted" : "autoCleanup.history.kept");
	const label = (field: "trigger" | "reason", code?: string) => {
		const key = `autoCleanup.${field}.${code}`;
		const value = t(key);
		return value === key ? unknown : value;
	};
	const date = row.at ? new Date(row.at) : null;
	return (
		<li
			tabIndex={-1}
			className="space-y-1 py-2 text-sc-sm text-(--sc-text-secondary) [overflow-wrap:anywhere] focus-visible:outline-2 focus-visible:outline-(--sc-focus-ring)"
		>
			<div className="flex flex-wrap items-baseline justify-between gap-x-2">
				<span className="text-sc-md font-medium text-(--sc-text)">
					{branchOnly ? t("autoCleanup.history.branchOnly") : basename(row.path) || unknown}
				</span>
				{date && Number.isFinite(date.getTime()) ? (
					<time dateTime={date.toISOString()} title={formatClockFull(row.at)} className="tabular-nums">
						{date.toLocaleString(uiLocale(), { dateStyle: "medium", timeStyle: "medium" })}
					</time>
				) : (
					t("autoCleanup.history.unknownTime")
				)}
			</div>
			<p>
				{t("autoCleanup.history.cause", {
					trigger: label("trigger", row.trigger),
					reason: label("reason", row.reason),
				})}
			</p>
			<p>
				{t("autoCleanup.history.result", {
					folder: branchOnly ? na : outcome(row.folderRemoved),
					branch: noBranch ? na : outcome(row.branchRemoved),
				})}
			</p>
			<div className="select-text text-sc-xs">
				<p>
					{branchOnly
						? t("autoCleanup.history.repo", { repo: row.repo ?? unknown })
						: (row.path ?? t("autoCleanup.history.unknownPath"))}
				</p>
				<p>{t("autoCleanup.history.branch", { branch: noBranch ? na : (row.branch ?? unknown) })}</p>
				<p>{t("autoCleanup.history.commit", { commit: row.commit ?? unknown })}</p>
			</div>
		</li>
	);
}

function RemovalHistory({ report }: { report: AutoCleanupReport }) {
	const t = useT();
	const [open, setOpen] = useState(false);
	const [limit, setLimit] = useState(HISTORY_PAGE);
	const rows = report.removals ?? [];
	const list = useRef<HTMLOListElement>(null);
	// Move past the previous page only on Show more, never on a scheduled refresh.
	useLayoutEffect(() => {
		if (limit > HISTORY_PAGE) list.current?.querySelectorAll("li")[limit - HISTORY_PAGE]?.focus();
	}, [limit]);
	return (
		<div data-cleanup-history="">
			<DisclosureButton
				className="min-h-10 text-sc-md font-medium text-(--sc-text-secondary)"
				onToggle={() => setOpen(!open)}
				open={open}
			>
				{t("autoCleanup.history.title")}
			</DisclosureButton>
			<Collapse open={open} className="pb-2">
				{rows.length === 0 ? (
					<p className="text-sc-sm text-(--sc-text-muted)">{t("autoCleanup.history.empty")}</p>
				) : (
					<>
						{report.moreRemovals && (
							<p className="text-sc-sm text-(--sc-text-muted)">
								{t("autoCleanup.history.recent", { count: rows.length })}
							</p>
						)}
						<ol ref={list} className="divide-y divide-(--sc-line)">
							{rows.slice(0, limit).map(row => (
								<RemovalRow key={row.index} row={row} />
							))}
						</ol>
						{rows.length > limit && (
							<Button size="sm" variant="secondary" onClick={() => setLimit(limit + HISTORY_PAGE)}>
								{t("autoCleanup.history.more")}
							</Button>
						)}
					</>
				)}
			</Collapse>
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
	const mode = policy?.mode ?? "global";
	return (
		<SettingsSelectRow
			disabled={disabled}
			label={project.name}
			onValueChange={next => {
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
		</SettingsSelectRow>
	);
}

export function AutoCleanupSection() {
	const t = useT();
	const [report, setReport] = useState<AutoCleanupReport | null>(null);
	const action = useAsyncAction();
	const busy = action.busy;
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
	const act = (req: Parameters<typeof window.omp.sessions.act>[0]) =>
		action.run(async () => {
			const result = await window.omp.sessions.act(req);
			if (result.kind === "autoCleanup") setReport(result.report);
			else if (result.kind === "failed") toastError({ title: t("autoCleanup.failed"), error: result.message });
		}, t("autoCleanup.failed"));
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
			<SettingsRow
				label={t("autoCleanup.title")}
				compactControl
				badge={
					<StatusDot label={on ? t("autoCleanup.on") : t("autoCleanup.off")} tone={on ? "success" : "neutral"} />
				}
				control={
					on && (
						<Button
							data-auto-cleanup-run-now
							disabled={busy || report.running}
							onClick={() => void act({ kind: "cleanupRunNow" })}
							size="sm"
							variant="secondary"
						>
							{report.running || busy ? t("autoCleanup.runningButton") : t("autoCleanup.runNow")}
						</Button>
					)
				}
				footer={
					<div className="space-y-1 text-sc-xs text-(--sc-text-muted)">
						{details.length > 0 && <p data-auto-cleanup-status>{details.join(" · ")}</p>}
						{preview && <PreviewNotice run={preview} />}
					</div>
				}
			/>
			<RemovalHistory report={report} />
			<RuleRows disabled={busy} onChange={setRules} prefix="auto-cleanup" rules={report.rules} />
			<div className="py-1.5">
				<p className="mt-1 text-sc-md text-(--sc-text-muted)" data-auto-cleanup-branch-note>
					{t("autoCleanup.branchNote")}
				</p>
				<SettingsAdvanced label={t("autoCleanup.advanced")}>
					<p className="text-sc-md text-(--sc-text-muted)">{t("autoCleanup.advancedDesc")}</p>
					{(["automationRuns", "orchestrationWorkers"] as const).map(key => (
						<SettingsSwitchRow
							checked={report.rules[key].enabled}
							description={t(`autoCleanup.rule.${key}Desc`)}
							disabled={busy}
							id={`auto-cleanup-${key}`}
							key={key}
							label={t(`autoCleanup.rule.${key}`)}
							onCheckedChange={enabled => setRules({ ...report.rules, [key]: { enabled } })}
							tipOnly
						/>
					))}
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
							<p className="pt-1 text-sc-md font-medium text-(--sc-text-secondary)">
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
		</div>
	);
}
