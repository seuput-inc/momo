import {
	CalendarClock,
	ChevronDown,
	ChevronRight,
	LayoutTemplate,
	MessageSquare,
	MoreHorizontal,
	Pencil,
	Play,
	Plus,
	Square,
	Trash2,
} from "lucide-react";
import { Fragment, useCallback, useEffect, useId, useRef, useState } from "react";
import type { Schedule, ScheduleDraft, ScheduleRun, SchedulesRequest, SchedulesState } from "../../../shared/schedules";
import { useBotFolderName } from "../../lib/bot-folder-name";
import { basename, cx, durationBetween, formatClock, formatTimeAgo } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { frequencySummary, RUN_STATUS_BADGE, runUsageText } from "../../lib/schedule-text";
import { useFocusedTabDevice } from "../../stores/remote";
import { useSessionStore } from "../../stores/session";
import { toastError } from "../../stores/toast";
import {
	Badge,
	Button,
	Card,
	Collapse,
	ConfirmDialog,
	EmptyState,
	IconButton,
	MenuButton,
	SearchField,
	SectionLabel,
	SkeletonRows,
	Switch,
	Tabs,
	Tooltip,
} from "../common";
import { openPeer } from "../layout/work-board/open-peer";
import { useFirstVisitTour } from "../onboarding/surface-tours";
import { MailAccounts } from "./MailAccounts";
import { ScheduleDialog, type ScheduleSeed } from "./ScheduleDialog";
import { SettingsRow, SettingsSection } from "./SettingsLayout";
import { RunLog } from "./schedules/RunLog";
import { WebhookPanel } from "./schedules/WebhookPanel";
import { SettingsLoadGate, useConfirm } from "./shared";

const RUNS_SHOWN = 20;
const SCHEDULE_TEMPLATES: readonly { id: string; frequency: Schedule["frequency"] }[] = [
	{ id: "review", frequency: { kind: "daily", time: "09:00", days: [1, 2, 3, 4, 5] } },
	{ id: "prs", frequency: { kind: "interval", minutes: 30 } },
	{ id: "cleanup", frequency: { kind: "daily", time: "17:00", days: [] } },
];

function groupsOf(schedules: readonly Schedule[], query: string, nameOfBot: (cwd: string) => string | undefined) {
	const needle = query.trim().toLowerCase();
	const groups = new Map<string, Schedule[]>();
	for (const schedule of schedules) {
		if (
			needle &&
			![schedule.name, schedule.prompt, schedule.cwd, nameOfBot(schedule.cwd) ?? ""].some(text =>
				text.toLowerCase().includes(needle),
			)
		)
			continue;
		groups.set(schedule.cwd, [...(groups.get(schedule.cwd) ?? []), schedule]);
	}
	return [...groups].map(([folder, items]) => ({ folder, items, botName: nameOfBot(folder) }));
}

export function SchedulesSection() {
	const t = useT();
	useFirstVisitTour("schedules");
	const cwd = useSessionStore(state => state.cwd);
	const device = useFocusedTabDevice();
	const nameOfBot = useBotFolderName();
	const [state, setState] = useState<SchedulesState | null>(null);
	const [loadError, setLoadError] = useState<unknown>(null);
	const [editing, setEditing] = useState<{ schedule: Schedule | null; template?: ScheduleSeed } | null>(null);
	const deleteConfirm = useConfirm<Schedule>();
	const [openLog, setOpenLog] = useState<string | null>(null);
	const [showAllRuns, setShowAllRuns] = useState(false);
	const [view, setView] = useState<"schedules" | "runs">("schedules");
	const [query, setQuery] = useState("");
	const [openHook, setOpenHook] = useState<string | null>(null);
	const masterId = useId();

	const pushes = useRef(0);
	const pushed = useCallback((next: SchedulesState) => {
		pushes.current++;
		setState(next);
	}, []);
	const settle = useCallback(async (reply: Promise<SchedulesState>) => {
		const seen = pushes.current;
		const next = await reply;
		if (pushes.current === seen) setState(next);
	}, []);
	const load = useCallback(async () => {
		setLoadError(null);
		try {
			await settle(window.omp.schedules.command({ action: "get" }, device));
		} catch (error) {
			setLoadError(error);
		}
	}, [device, settle]);
	useEffect(() => {
		setState(null);
		setOpenLog(null);
		const unsubscribe =
			device === undefined
				? window.omp.schedules.onState(pushed)
				: window.omp.schedules.onHostState((from, next) => from === device && pushed(next));
		void load();
		return unsubscribe;
	}, [load, device, pushed]);

	const send = async (request: SchedulesRequest): Promise<boolean> => {
		try {
			await settle(window.omp.schedules.command(request, device));
			return true;
		} catch (error) {
			toastError({ title: t("schedules.actionFailed"), error });
			return false;
		}
	};
	const save = async (draft: ScheduleDraft) => {
		const id = editing?.schedule?.id;
		await settle(
			window.omp.schedules.command(id ? { action: "save", id, draft } : { action: "save", draft }, device),
		);
		setEditing(null);
	};
	const fromTemplate = (id: string) => {
		const template = SCHEDULE_TEMPLATES.find(item => item.id === id);
		if (!template) return;
		setEditing({
			schedule: null,
			template: {
				name: t(`schedules.template.${id}.name`),
				prompt: t(`schedules.template.${id}.prompt`),
				frequency: template.frequency,
			},
		});
	};

	if (!state) {
		return (
			<SettingsSection>
				<SettingsLoadGate
					error={loadError}
					errorTitle={t("schedules.loadFailed")}
					loadingFallback={<SkeletonRows label={t("schedules.loading")} widths={[70, 52, 64]} />}
					onRetry={() => void load()}
					ready={false}
					retryVariant={undefined}
				>
					{null}
				</SettingsLoadGate>
			</SettingsSection>
		);
	}

	const running = new Map(state.runs.filter(run => run.status === "running").map(run => [run.scheduleId, run]));
	const lastRun = (id: string) => state.runs.find(run => run.scheduleId === id && run.status !== "running");
	const names = new Map(state.schedules.map(schedule => [schedule.id, schedule.name]));
	const runs = showAllRuns ? state.runs : state.runs.slice(0, RUNS_SHOWN);
	const nameForFolder = (path: string) => nameOfBot(path, device);
	const groups = groupsOf(state.schedules, query, nameForFolder);
	const toggleLog = (runId: string) => setOpenLog(current => (current === runId ? null : runId));
	const newButton = (
		<Button
			data-schedule-new
			icon={<Plus />}
			onClick={() => setEditing({ schedule: null })}
			size="sm"
			variant="secondary"
		>
			{t("schedules.new")}
		</Button>
	);

	const scheduleRow = (schedule: Schedule) => {
		const active = running.get(schedule.id);
		const last = lastRun(schedule.id);
		const next = state.nextRuns[schedule.id];
		const hook = schedule.frequency.kind === "event" && schedule.frequency.event.source === "webhook";
		const hookOpen = openHook === schedule.id;
		return (
			<li className="flex flex-col" data-schedule={schedule.id} key={schedule.id}>
				<div className="flex items-center gap-2 py-1.5">
					<CalendarClock aria-hidden className="size-(--sc-icon-md) shrink-0 text-(--sc-text-muted)" />
					<div className="flex min-w-0 flex-1 flex-col">
						<span className="omp-sched-name truncate text-sc-md font-medium text-(--sc-text)">
							{schedule.name}
						</span>
						<span className="omp-sched-meta flex min-w-0 items-center gap-1.5 text-sc-xs text-(--sc-text-muted)">
							{active ? (
								<Badge dot pulse variant="info">
									{t("schedules.status.running")}
								</Badge>
							) : (
								last && (
									<Badge variant={RUN_STATUS_BADGE[last.status]}>{t(`schedules.status.${last.status}`)}</Badge>
								)
							)}
							<span className="omp-sched-detail min-w-0 truncate">
								{frequencySummary(schedule.frequency, nameForFolder)}
								{schedule.model ? ` · ${schedule.model}` : ""}
							</span>
							<span className="shrink-0" data-schedule-next>
								{!schedule.enabled
									? schedule.fired
										? t(`schedules.fired.${schedule.fired.outcome}`, { time: formatClock(schedule.fired.at) })
										: t("schedules.nextOff")
									: state.paused
										? t("schedules.nextPaused")
										: next
											? t("schedules.next", { time: formatClock(next) })
											: ""}
							</span>
						</span>
					</div>
					<div className="flex shrink-0 items-center gap-0.5">
						{hook && (
							<IconButton
								aria-expanded={hookOpen}
								data-schedule-webhook-toggle
								icon={hookOpen ? <ChevronDown /> : <ChevronRight />}
								label={t("schedules.webhook.toggle", { name: schedule.name })}
								onClick={() => setOpenHook(hookOpen ? null : schedule.id)}
								size="sm"
							/>
						)}
						<Switch
							checked={schedule.enabled}
							className="me-1.5"
							label={t("schedules.enabled", { name: schedule.name })}
							onCheckedChange={enabled => void send({ action: "setEnabled", id: schedule.id, enabled })}
						/>
						{active ? (
							<IconButton
								icon={<Square />}
								label={t("schedules.stop", { name: schedule.name })}
								onClick={() => void send({ action: "stop", runId: active.id })}
								size="sm"
							/>
						) : (
							<IconButton
								data-schedule-run
								icon={<Play />}
								label={t("schedules.runNow", { name: schedule.name })}
								onClick={() => void send({ action: "runNow", id: schedule.id })}
								size="sm"
							/>
						)}
						<MenuButton
							align="end"
							icon={<MoreHorizontal />}
							items={[
								{
									id: "edit",
									label: t("schedules.edit"),
									icon: Pencil,
									onSelect: () => setEditing({ schedule }),
								},
								{
									id: "delete",
									label: t("schedules.delete"),
									icon: Trash2,
									danger: true,
									onSelect: () => deleteConfirm.ask(schedule),
								},
							]}
							label={t("schedules.menu", { name: schedule.name })}
							size="sm"
						/>
					</div>
				</div>
				{hook && (
					<Collapse open={hookOpen}>
						<WebhookPanel
							calls={state.calls?.[schedule.id] ?? []}
							onShowRun={runId => {
								setView("runs");
								setOpenLog(runId);
							}}
							schedule={schedule}
							send={send}
						/>
					</Collapse>
				)}
			</li>
		);
	};

	return (
		<>
			<Tabs
				activeId={view}
				ariaLabel={t("schedules.view")}
				className="mb-3"
				data-schedules-view
				onChange={id => setView(id === "runs" ? "runs" : "schedules")}
				tabs={[
					{ id: "schedules", label: t("schedules.view.schedules") },
					{ id: "runs", label: t("schedules.view.runs"), badge: state.runs.length || undefined },
				]}
				variant="segmented"
			/>
			{view === "runs" ? (
				<SettingsSection id="settings-schedules-all-runs">
					<RunsTable
						botName={nameForFolder}
						device={device}
						onOpenSession={run => {
							if (run.session)
								void openPeer({ kind: "path", sessionPath: run.session, ...(device ? { device } : {}) });
						}}
						onRunAgain={id => void send({ action: "runNow", id })}
						onToggleLog={toggleLog}
						openLog={openLog}
						runs={state.runs}
						schedules={state.schedules}
					/>
				</SettingsSection>
			) : (
				<>
					<SettingsSection
						actions={
							state.schedules.length > 0 ? (
								<div className="flex items-center gap-1">
									{newButton}
									<MenuButton
										align="end"
										icon={<LayoutTemplate />}
										items={SCHEDULE_TEMPLATES.map(template => ({
											id: template.id,
											label: t(`schedules.template.${template.id}.name`),
											description: frequencySummary(template.frequency),
											onSelect: () => fromTemplate(template.id),
										}))}
										label={t("schedules.templates")}
										size="sm"
									/>
								</div>
							) : undefined
						}
						id="settings-schedules-list"
					>
						<SettingsRow
							compactControl
							control={
								<Switch
									checked={!state.paused}
									data-schedules-master
									id={masterId}
									onCheckedChange={checked => void send({ action: "setPaused", paused: !checked })}
								/>
							}
							description={t("schedules.note")}
							htmlFor={masterId}
							label={t("schedules.master")}
							tipOnly
						/>
						{state.schedules.length === 0 ? (
							<>
								<SettingsRow
									compactControl
									control={newButton}
									id="settings-schedules-empty"
									label={<span className="text-(--sc-text-muted)">{t("schedules.empty")}</span>}
								/>
								<div className="flex flex-wrap items-center gap-1.5 py-1" data-schedule-templates>
									<span className="text-sc-xs text-(--sc-text-muted)">{t("schedules.templatesLead")}</span>
									{SCHEDULE_TEMPLATES.map(template => (
										<Button
											data-schedule-template={template.id}
											key={template.id}
											onClick={() => fromTemplate(template.id)}
											size="sm"
											variant="ghost"
										>
											{t(`schedules.template.${template.id}.name`)}
										</Button>
									))}
								</div>
							</>
						) : (
							<div className="flex flex-col gap-2" data-schedule-list>
								<SearchField
									controlSize="sm"
									data-schedule-search
									label={t("schedules.search")}
									onValueChange={setQuery}
									placeholder={t("schedules.search")}
									value={query}
								/>
								{groups.length === 0 ? (
									<p className="py-1 text-sc-sm text-(--sc-text-muted)">{t("schedules.noMatch")}</p>
								) : (
									groups.map(({ folder, items, botName }) => (
										<div data-schedule-group={folder} key={folder}>
											<SectionLabel as="h3" count={items.length}>
												<span title={botName ?? folder}>{botName ?? (basename(folder) || folder)}</span>
											</SectionLabel>
											<ul className="flex flex-col divide-y divide-(--sc-line) border-t border-(--sc-line)">
												{items.map(scheduleRow)}
											</ul>
										</div>
									))
								)}
							</div>
						)}
					</SettingsSection>

					<MailAccounts device={device} />

					{state.runs.length > 0 && (
						<SettingsSection id="settings-schedules-runs" title={t("schedules.runs")}>
							<ul className="flex flex-col" data-schedule-runs>
								{runs.map(run => (
									<RunRow
										device={device}
										key={run.id}
										name={names.get(run.scheduleId) ?? t("schedules.deletedSchedule")}
										onResend={
											device && !state.deviceEdits
												? undefined
												: () => void send({ action: "resend", runId: run.id })
										}
										onToggleLog={() => toggleLog(run.id)}
										open={openLog === run.id}
										run={run}
									/>
								))}
							</ul>
							{state.runs.length > RUNS_SHOWN && (
								<Button
									aria-expanded={showAllRuns}
									onClick={() => setShowAllRuns(v => !v)}
									size="sm"
									variant="ghost"
								>
									{showAllRuns
										? t("schedules.runsFewer")
										: t("schedules.runsAll", { count: state.runs.length })}
								</Button>
							)}
						</SettingsSection>
					)}
				</>
			)}

			<ScheduleDialog
				defaultCwd={cwd ?? ""}
				device={device}
				deviceEdits={state.deviceEdits}
				onClose={() => setEditing(null)}
				onSave={save}
				open={editing !== null}
				schedule={editing?.schedule ?? null}
				template={editing?.template ?? null}
			/>
			<ConfirmDialog
				confirmLabel={t("schedules.delete")}
				consequence={t("schedules.deleteMessage", { name: deleteConfirm.target?.name ?? "" })}
				onCancel={deleteConfirm.cancel}
				onConfirm={() => deleteConfirm.confirm(target => send({ action: "delete", id: target.id }))}
				open={deleteConfirm.target !== null}
				title={t("schedules.deleteTitle")}
			/>
		</>
	);
}

function RunRow(p: {
	run: ScheduleRun;
	name: string;
	open: boolean;
	onToggleLog: () => void;
	device: string | undefined;
	onResend?: () => void;
}) {
	const t = useT();
	const { run } = p;
	const duration = run.status === "skipped" ? null : durationBetween(run.startedAt, run.endedAt);
	const Chevron = p.open ? ChevronDown : ChevronRight;
	return (
		<li className="border-b border-(--sc-line) last:border-b-0" data-schedule-run-row={run.id}>
			<div className="omp-run-head flex min-w-0 items-center gap-2 py-2">
				<Badge variant={RUN_STATUS_BADGE[run.status]}>{t(`schedules.status.${run.status}`)}</Badge>
				{run.repeats && run.repeats > 1 ? (
					<span className="shrink-0 text-sc-xs text-(--sc-text-muted)" data-schedule-run-repeats>
						{t("schedules.repeats", { count: run.repeats })}
					</span>
				) : null}
				<span className="omp-run-name min-w-0 flex-1 truncate text-sc-sm text-(--sc-text)">
					{p.name}
					{run.trigger !== "schedule" && (
						<span className="text-(--sc-text-muted)"> · {t(`schedules.trigger.${run.trigger}`)}</span>
					)}
					{run.outcome && (
						<span className="text-(--sc-text-muted)" data-schedule-run-outcome={run.outcome}>
							{" · "}
							{t(`schedules.outcome.${run.outcome}`)}
						</span>
					)}
				</span>
				<Tooltip content={formatClock(run.startedAt)}>
					<span className="shrink-0 text-sc-xs text-(--sc-text-muted)" tabIndex={0}>
						{formatTimeAgo(run.startedAt)}
						{duration ? ` · ${duration}` : ""}
						{run.usage ? ` · ${runUsageText(run.usage)}` : ""}
					</span>
				</Tooltip>
				{run.notStarted && !run.resentAs && p.onResend && (
					<Button onClick={p.onResend} size="sm" variant="ghost">
						{t("schedules.resend")}
					</Button>
				)}
				{run.status !== "skipped" && (
					<Button aria-expanded={p.open} icon={<Chevron />} onClick={p.onToggleLog} size="sm" variant="ghost">
						{p.open ? t("schedules.hideLog") : t("schedules.showLog")}
					</Button>
				)}
			</div>
			{(run.error || (run.status === "failed" && run.exitCode !== null)) && (
				<p className="pb-2 text-sc-md text-(--sc-text-muted)">
					{run.error ?? t("schedules.exitCode", { code: run.exitCode ?? "" })}
				</p>
			)}
			{run.detail && (
				<p className="pb-2 text-sc-md whitespace-pre-wrap text-(--sc-text-muted)" data-schedule-run-detail>
					{run.detail}
				</p>
			)}
			{p.open && <RunLog device={p.device} run={run} />}
		</li>
	);
}

const RUNS_CELL = "border-b border-(--sc-line) px-2 py-1.5 align-middle";
const RUNS_HEAD = cx(RUNS_CELL, "text-sc-xs font-medium whitespace-nowrap text-(--sc-text-muted)");
const RUNS_COLUMNS = ["schedule", "trigger", "status", "started", "duration", "usage"] as const;

function RunsTable({
	botName,
	runs,
	schedules,
	device,
	openLog,
	onToggleLog,
	onRunAgain,
	onOpenSession,
}: {
	botName: (path: string) => string | undefined;
	runs: readonly ScheduleRun[];
	schedules: readonly Schedule[];
	device: string | undefined;
	openLog: string | null;
	onToggleLog: (runId: string) => void;
	onRunAgain: (scheduleId: string) => void;
	onOpenSession: (run: ScheduleRun) => void;
}) {
	const t = useT();
	if (runs.length === 0) return <EmptyState size="row" title={t("schedules.allRuns.empty")} />;
	const byId = new Map(schedules.map(schedule => [schedule.id, schedule]));
	return (
		<Card className="overflow-x-auto" data-schedule-runs-table padding="none">
			<table className="w-full min-w-[40rem] border-separate border-spacing-0 text-left text-sc-sm">
				<thead>
					<tr>
						{RUNS_COLUMNS.map(col => (
							<th className={RUNS_HEAD} key={col} scope="col">
								{t(`schedules.allRuns.${col}`)}
							</th>
						))}
						<th className={RUNS_HEAD} scope="col">
							<span className="sr-only">{t("schedules.allRuns.actions")}</span>
						</th>
					</tr>
				</thead>
				<tbody>
					{runs.map(run => {
						const schedule = byId.get(run.scheduleId);
						const name = schedule?.name ?? t("schedules.deletedSchedule");
						const open = openLog === run.id;
						const Chevron = open ? ChevronDown : ChevronRight;
						const duration = run.status === "skipped" ? null : durationBetween(run.startedAt, run.endedAt);
						return (
							<Fragment key={run.id}>
								<tr data-schedule-table-run={run.id}>
									<td className={cx(RUNS_CELL, "max-w-[14rem]")}>
										<div className="truncate text-(--sc-text)">{name}</div>
										{run.worktree && (
											<div
												className="truncate text-sc-xs text-(--sc-text-muted)"
												data-schedule-run-worktree
												title={run.worktree}
											>
												{t("schedules.allRuns.worktree", { name: basename(run.worktree) || run.worktree })}
											</div>
										)}
									</td>
									<td className={cx(RUNS_CELL, "max-w-[12rem] truncate text-(--sc-text-muted)")}>
										{run.trigger === "schedule"
											? schedule
												? frequencySummary(schedule.frequency, botName)
												: "—"
											: t(`schedules.trigger.${run.trigger}`)}
									</td>
									<td className={RUNS_CELL}>
										<Badge variant={RUN_STATUS_BADGE[run.status]}>
											{t(`schedules.status.${run.status}`)}
										</Badge>
									</td>
									<td
										className={cx(RUNS_CELL, "whitespace-nowrap text-(--sc-text-muted)")}
										title={formatClock(run.startedAt)}
									>
										{formatTimeAgo(run.startedAt)}
									</td>
									<td className={cx(RUNS_CELL, "whitespace-nowrap tabular-nums text-(--sc-text-muted)")}>
										{duration ?? "—"}
									</td>
									<td className={cx(RUNS_CELL, "whitespace-nowrap tabular-nums text-(--sc-text-muted)")}>
										{run.usage ? runUsageText(run.usage) : "—"}
									</td>
									<td className={cx(RUNS_CELL, "whitespace-nowrap")}>
										<div className="flex items-center justify-end gap-0.5">
											{run.status !== "skipped" && (
												<IconButton
													aria-expanded={open}
													icon={<Chevron />}
													label={open ? t("schedules.hideLog") : t("schedules.allRuns.viewLog")}
													onClick={() => onToggleLog(run.id)}
													size="sm"
												/>
											)}
											{run.session && (
												<IconButton
													data-schedule-open-session
													icon={<MessageSquare />}
													label={t("schedules.allRuns.openSession")}
													onClick={() => onOpenSession(run)}
													size="sm"
												/>
											)}
											{schedule && (
												<IconButton
													icon={<Play />}
													label={t("schedules.allRuns.runAgain", { name })}
													onClick={() => onRunAgain(schedule.id)}
													size="sm"
												/>
											)}
										</div>
									</td>
								</tr>
								{open && (
									<tr>
										<td className="px-2 pt-1" colSpan={7}>
											<RunLog device={device} run={run} />
										</td>
									</tr>
								)}
							</Fragment>
						);
					})}
				</tbody>
			</table>
		</Card>
	);
}
