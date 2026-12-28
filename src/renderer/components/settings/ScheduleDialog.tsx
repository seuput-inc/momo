import { FolderOpen, Plus, X } from "lucide-react";
import { useEffect, useId, useMemo, useState } from "react";
import { accountProviderKey } from "../../../shared/account-provider";
import { enabledAccounts } from "../../../shared/accounts";
import { accountModelRefKey } from "../../../shared/orchestration";
import {
	GITHUB_RUN_CONCLUSIONS,
	type GithubRunConclusion,
	SCHEDULE_MAX_INTERVAL,
	SCHEDULE_THINKING_LEVELS,
	type Schedule,
	type ScheduleDraft,
	type ScheduleEvent,
	type ScheduleFrequency,
	type ScheduleThinking,
	scheduleDraftProblem,
	WEBHOOK_FILTER_LIMITS,
	WEBHOOK_WHERE_OPS,
	type WebhookWhereOp,
} from "../../../shared/schedules";
import { useBotFolderName } from "../../lib/bot-folder-name";
import { useBotsAvailable } from "../../lib/bots-source";
import { errorDetail } from "../../lib/error-detail";
import { useT } from "../../lib/i18n";
import { frequencySummary, weekdayNames } from "../../lib/schedule-text";
import { pickWorkspaceDirectory } from "../../lib/workspace-dirs";
import { ensureBots, useBotsStore } from "../../stores/bots";
import { useUsageOverviewStore } from "../../stores/usage-overview";
import { Button, FieldLabel, IconButton, Input, PathText, Select, SwitchField, TextArea } from "../common";
import { autoRoute, type PickerRow, pickerRows, providerTabsOf } from "../dialogs/coordinator-picker-model";
import { useAccountTarget } from "./accounts/account-target";
import { ModelValueSelect } from "./ModelValueSelect";
import { CheckRow, FormModal } from "./shared";

type IntervalUnit = "minutes" | "hours";
type TriggerKind = "interval" | "daily" | "cron" | "webhook" | "githubRun";
type WhereRow = { path: string; op: WebhookWhereOp; values: string };
type WebhookFilters = { where: WhereRow[]; contains: string; pick: string };
type GithubRunForm = {
	repo: string;
	run: string;
	conclusion: GithubRunConclusion | "";
	by: string;
	bound: { repo: string; run: number; repoId: number } | null;
};

const TRIGGER_KINDS: readonly TriggerKind[] = ["daily", "interval", "cron", "webhook", "githubRun"];
const OP_KEY: Record<WebhookWhereOp, string> = {
	"=": "schedules.where.op.eq",
	"!=": "schedules.where.op.ne",
	contains: "schedules.where.op.contains",
	exists: "schedules.where.op.exists",
	"!exists": "schedules.where.op.missing",
};
const opTakesValues = (op: WebhookWhereOp) => op !== "exists" && op !== "!exists";

function localInput(iso: string): string {
	const at = new Date(iso);
	return Number.isNaN(at.getTime())
		? ""
		: new Date(at.getTime() - at.getTimezoneOffset() * 60_000).toISOString().slice(0, 16);
}

export type ScheduleSeed = Pick<ScheduleDraft, "name" | "prompt" | "frequency"> & Partial<ScheduleDraft>;

interface Form {
	name: string;
	prompt: string;
	cwd: string;
	kind: TriggerKind;
	fixed: ScheduleFrequency | null;
	every: string;
	unit: IntervalUnit;
	time: string;
	days: number[];
	cron: string;
	key: string;
	filters: WebhookFilters;
	githubRun: GithubRunForm;
	model: string;
	thinking: ScheduleThinking | "";
	worktree: boolean;
	autoApprove: boolean;
	enabled: boolean;
	wakeSession: string;
}

function formFor(seed: ScheduleSeed | null, cwd: string): Form {
	const frequency = seed?.frequency;
	const minutes = frequency?.kind === "interval" ? frequency.minutes : 60;
	const hours = minutes % 60 === 0;
	const webhook = frequency?.kind === "event" && frequency.event.source === "webhook" ? frequency.event : null;
	const runWait =
		frequency?.kind === "event" && frequency.event.source === "github" && frequency.event.run
			? frequency.event
			: null;
	const runBy = frequency?.kind === "event" && runWait ? frequency.by : undefined;
	return {
		name: seed?.name ?? "",
		prompt: seed?.prompt ?? "",
		cwd: seed?.cwd ?? cwd,
		kind: webhook
			? "webhook"
			: runWait
				? "githubRun"
				: frequency?.kind === "interval" || frequency?.kind === "cron"
					? frequency.kind
					: "daily",
		fixed:
			frequency?.kind === "once" || (frequency?.kind === "event" && !runWait && (!webhook || frequency.by))
				? frequency
				: null,
		githubRun: {
			repo: runWait?.repo ?? "",
			run: runWait?.run ? String(runWait.run.id) : "",
			conclusion: runWait?.conclusion ?? "",
			by: runBy ? localInput(runBy) : "",
			bound:
				runWait?.run?.repoId !== undefined
					? { repo: runWait.repo, run: runWait.run.id, repoId: runWait.run.repoId }
					: null,
		},
		every: String(hours ? minutes / 60 : minutes),
		unit: hours ? "hours" : "minutes",
		time: frequency?.kind === "daily" ? frequency.time : "09:00",
		days: frequency?.kind === "daily" ? frequency.days : [],
		cron: frequency?.kind === "cron" ? frequency.expr : "0 9 * * 1-5",
		key: webhook?.key ?? "",
		filters: {
			where: (webhook?.where ?? []).map(test => ({
				path: test.path,
				op: test.op,
				values: (test.values ?? []).join(", "),
			})),
			contains: webhook?.contains ?? "",
			pick: (webhook?.pick ?? []).join(", "),
		},
		model: seed?.model ?? "",
		// Off is no longer offered (#244): a schedule saved at Off opens on the default.
		thinking: seed?.thinking && seed.thinking !== "off" ? seed.thinking : "",
		worktree: seed?.worktree ?? false,
		autoApprove: seed?.autoApprove ?? false,
		enabled: seed?.enabled ?? true,
		wakeSession: seed?.wakeSession ?? "",
	};
}

const commaList = (text: string) =>
	text
		.split(",")
		.map(item => item.trim())
		.filter(Boolean);

function webhookEvent(form: Form): ScheduleEvent {
	const where = form.filters.where
		.filter(row => row.path.trim())
		.map(row => ({
			path: row.path.trim(),
			op: row.op,
			...(opTakesValues(row.op) ? { values: commaList(row.values) } : {}),
		}));
	const contains = form.filters.contains.trim();
	const pick = commaList(form.filters.pick);
	return {
		source: "webhook",
		key: form.key,
		...(where.length > 0 ? { where } : {}),
		...(contains ? { contains } : {}),
		...(pick.length > 0 ? { pick } : {}),
	};
}

function githubRunFrequency(form: GithubRunForm): ScheduleFrequency {
	const repo = form.repo.trim();
	const id = Number(form.run.trim());
	const repoId = form.bound && form.bound.repo === repo && form.bound.run === id ? form.bound.repoId : undefined;
	const by = form.by ? new Date(form.by) : null;
	return {
		kind: "event",
		event: {
			source: "github",
			repo,
			events: ["workflow_finished"],
			run: { id, ...(repoId === undefined ? {} : { repoId }) },
			...(form.conclusion ? { conclusion: form.conclusion } : {}),
		},
		...(by ? { by: Number.isNaN(by.getTime()) ? form.by : by.toISOString() } : {}),
	};
}

function frequencyOf(form: Form): ScheduleFrequency {
	if (form.fixed) return form.fixed;
	const every = Number(form.every);
	switch (form.kind) {
		case "interval":
			return { kind: "interval", minutes: form.unit === "hours" ? every * 60 : every };
		case "daily":
			return { kind: "daily", time: form.time, days: form.days.toSorted() };
		case "cron":
			return { kind: "cron", expr: form.cron.trim() };
		case "webhook":
			return { kind: "event", event: webhookEvent(form) };
		case "githubRun":
			return githubRunFrequency(form.githubRun);
	}
}

function draftOf(form: Form): ScheduleDraft {
	return {
		name: form.name.trim(),
		prompt: form.prompt,
		cwd: form.cwd,
		frequency: frequencyOf(form),
		model: form.model.trim() || null,
		autoApprove: form.autoApprove,
		enabled: form.enabled,
		...(form.wakeSession
			? { wakeSession: form.wakeSession }
			: { thinking: form.thinking || null, worktree: form.worktree }),
	};
}

function problemOf(draft: ScheduleDraft) {
	const { frequency } = draft;
	if (frequency.kind === "event" && frequency.event.source === "webhook" && frequency.event.key === "") {
		return scheduleDraftProblem({
			...draft,
			frequency: { ...frequency, event: { ...frequency.event, key: "0".repeat(16) } },
		});
	}
	return scheduleDraftProblem(draft);
}

function WebhookFilterFields(p: {
	filters: WebhookFilters;
	onChange: (next: WebhookFilters) => void;
	error?: string;
	idPrefix: string;
}) {
	const t = useT();
	const setRow = (index: number, row: Partial<WhereRow>) =>
		p.onChange({
			...p.filters,
			where: p.filters.where.map((item, at) => (at === index ? { ...item, ...row } : item)),
		});
	return (
		<div className="flex flex-col gap-3" data-schedule-webhook-filters>
			<div aria-labelledby={`${p.idPrefix}-where-label`} className="flex flex-col gap-1.5" role="group">
				<FieldLabel as="span" id={`${p.idPrefix}-where-label`}>
					{t("schedules.where.title")}
				</FieldLabel>
				<p className="text-sc-md text-(--sc-text-muted)">{t("schedules.where.hint")}</p>
				{p.filters.where.map((row, index) => (
					<div className="flex flex-wrap items-center gap-1.5" data-schedule-where={index} key={index}>
						<Input
							aria-label={t("schedules.where.path")}
							className="min-w-32 flex-1"
							controlSize="sm"
							maxLength={WEBHOOK_FILTER_LIMITS.path}
							mono
							onChange={e => setRow(index, { path: e.target.value })}
							placeholder="body.action"
							value={row.path}
						/>
						<Select
							aria-label={t("schedules.where.op")}
							controlSize="sm"
							onChange={e => setRow(index, { op: e.target.value as WebhookWhereOp })}
							options={WEBHOOK_WHERE_OPS.map(op => ({ value: op, label: t(OP_KEY[op]) }))}
							value={row.op}
						/>
						{opTakesValues(row.op) && (
							<Input
								aria-label={t("schedules.where.values")}
								className="min-w-32 flex-1"
								controlSize="sm"
								onChange={e => setRow(index, { values: e.target.value })}
								placeholder={t("schedules.where.valuesPlaceholder")}
								value={row.values}
							/>
						)}
						<IconButton
							icon={<X />}
							label={t("schedules.where.remove")}
							onClick={() =>
								p.onChange({ ...p.filters, where: p.filters.where.filter((_, at) => at !== index) })
							}
							size="sm"
						/>
					</div>
				))}
				<div>
					<Button
						disabled={p.filters.where.length >= WEBHOOK_FILTER_LIMITS.where}
						icon={<Plus />}
						onClick={() =>
							p.onChange({ ...p.filters, where: [...p.filters.where, { path: "body.", op: "=", values: "" }] })
						}
						size="sm"
						variant="ghost"
					>
						{t("schedules.where.add")}
					</Button>
				</div>
				{p.error && (
					<span className="text-sc-sm text-(--sc-danger)" role="alert">
						{p.error}
					</span>
				)}
			</div>
			<Input
				label={t("schedules.where.contains")}
				maxLength={WEBHOOK_FILTER_LIMITS.value}
				onChange={e => p.onChange({ ...p.filters, contains: e.target.value })}
				value={p.filters.contains}
			/>
			<Input
				hint={t("schedules.where.pickHint")}
				label={t("schedules.where.pick")}
				mono
				onChange={e => p.onChange({ ...p.filters, pick: e.target.value })}
				placeholder="body.action, headers.x-github-event"
				value={p.filters.pick}
			/>
		</div>
	);
}

function GithubRunFields(p: { value: GithubRunForm; onChange: (value: GithubRunForm) => void; error?: string }) {
	const t = useT();
	const set = <K extends keyof GithubRunForm>(key: K, next: GithubRunForm[K]) =>
		p.onChange({ ...p.value, [key]: next });
	const bound =
		p.value.bound && p.value.bound.repo === p.value.repo.trim() && String(p.value.bound.run) === p.value.run.trim()
			? p.value.bound.repoId
			: null;
	return (
		<div className="flex flex-col gap-2" data-schedule-github-run>
			<Input
				hint={
					bound === null
						? t("schedules.field.githubRepoHint")
						: t("schedules.field.githubRepoId", { id: String(bound) })
				}
				label={t("schedules.field.githubRepo")}
				mono
				onChange={e => set("repo", e.target.value)}
				placeholder="owner/name"
				value={p.value.repo}
			/>
			<Input
				data-schedule-github-run-id
				error={p.error}
				hint={t("schedules.field.githubRunHint")}
				inputMode="numeric"
				label={t("schedules.field.githubRun")}
				mono
				onChange={e => set("run", e.target.value)}
				value={p.value.run}
			/>
			<Select
				data-schedule-github-conclusion
				label={t("schedules.field.githubConclusion")}
				onChange={e => set("conclusion", e.target.value as GithubRunConclusion | "")}
				options={[
					{ value: "", label: t("schedules.field.githubConclusionAny") },
					...GITHUB_RUN_CONCLUSIONS.map(conclusion => ({
						value: conclusion,
						label: t(`schedules.conclusion.${conclusion}`),
					})),
				]}
				value={p.value.conclusion}
			/>
			<Input
				hint={t("schedules.field.githubByHint")}
				label={t("schedules.field.githubBy")}
				onChange={e => set("by", e.target.value)}
				type="datetime-local"
				value={p.value.by}
			/>
		</div>
	);
}

export function ScheduleDialog({
	open,
	schedule,
	template = null,
	defaultCwd,
	device,
	deviceEdits = false,
	onClose,
	onSave,
}: {
	open: boolean;
	schedule: Schedule | null;
	template?: ScheduleSeed | null;
	defaultCwd: string;
	device?: string;
	/** Whether that computer takes a bot's chat from here (`SchedulesState.deviceEdits`). */
	deviceEdits?: boolean;
	onClose: () => void;
	onSave: (draft: ScheduleDraft) => Promise<void>;
}) {
	const t = useT();
	const { accountsStore: useScheduleAccounts, api } = useAccountTarget(device, open);
	const accounts = useScheduleAccounts(state => state.accounts);
	const loadAccounts = useScheduleAccounts(state => state.load);
	useEffect(() => {
		if (open && api) void loadAccounts(device !== undefined);
	}, [open, api, device, loadAccounts]);
	const usage = useUsageOverviewStore(state =>
		open && state.device === device ? state.overview?.entries : undefined,
	);
	const modelGroups = useMemo(() => {
		if (!open) return [];
		const active = enabledAccounts(accounts);
		const tabs = providerTabsOf(active, t);
		const rows = pickerRows(active, tabs, "", t);
		const selector = ({ account, model }: PickerRow["routes"][number]) =>
			`account:${accountModelRefKey({ accountId: account.id, modelId: model.id, subProvider: model.subProvider })}`;
		const routeOption = (route: PickerRow["routes"][number]) => ({
			value: selector(route),
			provider: accountProviderKey(route.account.backend, route.subProvider),
			label: route.model.name || route.model.id,
		});
		return tabs
			.map(tab => ({
				label: tab.label,
				options: rows
					.filter(row => row.tab === tab.id)
					.map(row => {
						const route = autoRoute(row, null, usage, Date.now());
						return {
							...routeOption(route),
							alternates: row.routes.filter(candidate => candidate !== route).map(routeOption),
						};
					}),
			}))
			.filter(group => group.options.length);
	}, [open, accounts, t, usage]);
	const seed = schedule ?? template;
	const formId = useId();
	const [form, setForm] = useState<Form>(() => formFor(seed, defaultCwd));
	const [saving, setSaving] = useState(false);
	const [error, setError] = useState<string | null>(null);
	const [touched, setTouched] = useState(false);
	useEffect(() => {
		if (!open) return;
		setForm(formFor(seed, defaultCwd));
		setError(null);
		setTouched(false);
	}, [open, seed, defaultCwd]);

	const set = <K extends keyof Form>(key: K, value: Form[K]) => setForm(current => ({ ...current, [key]: value }));
	const draft = draftOf(form);
	const problem = problemOf(draft);
	const days = weekdayNames();
	const botsAvailable = useBotsAvailable();
	const nameOfBot = useBotFolderName();
	const bots = useBotsStore(state => state.state.bots).filter(bot => bot.home && bot.device === device);
	useEffect(() => {
		if (botsAvailable) ensureBots();
	}, [botsAvailable]);
	const botOptions = [
		...(schedule?.wakeSession ? [] : [{ value: "", label: t("schedules.field.runsFresh") }]),
		...bots.map(bot => ({ value: bot.home ?? "", label: t("schedules.field.runsInBot", { name: bot.name }) })),
		...(form.wakeSession && !bots.some(bot => bot.home === form.wakeSession)
			? [{ value: form.wakeSession, label: t("schedules.field.runsInSession") }]
			: []),
	];

	const submit = async () => {
		setTouched(true);
		if (problem) return;
		setSaving(true);
		setError(null);
		try {
			await onSave(draft);
		} catch (cause) {
			setError(errorDetail(cause));
		} finally {
			setSaving(false);
		}
	};

	return (
		<FormModal
			formClassName="flex flex-col gap-4"
			formProps={{ "data-schedule-form": true }}
			onClose={onClose}
			onSubmit={submit}
			open={open}
			saving={saving}
			size="md"
			submitLabel={schedule ? t("schedules.save") : t("schedules.create")}
			title={schedule ? t("schedules.dialog.edit") : t("schedules.dialog.new")}
		>
			<Input
				autoFocus
				error={touched && problem === "name" ? t("schedules.problem.name") : undefined}
				label={t("schedules.field.name")}
				onChange={e => set("name", e.target.value)}
				value={form.name}
			/>
			<TextArea
				error={touched && problem === "prompt" ? t("schedules.problem.prompt") : undefined}
				hint={t("schedules.field.promptHint")}
				label={t("schedules.field.prompt")}
				onChange={e => set("prompt", e.target.value)}
				rows={4}
				value={form.prompt}
			/>
			{botsAvailable && (!device || deviceEdits) && (bots.length > 0 || form.wakeSession) && (
				<Select
					hint={t("schedules.field.runsInHint")}
					label={t("schedules.field.runsIn")}
					onChange={e => {
						const home = e.target.value;
						const bot = bots.find(known => known.home === home);
						setForm(current => ({ ...current, wakeSession: home, ...(bot ? { cwd: bot.folder } : {}) }));
					}}
					options={botOptions}
					value={form.wakeSession}
				/>
			)}
			<div aria-labelledby={`${formId}-cwd-label`} role="group">
				<FieldLabel as="span" id={`${formId}-cwd-label`}>
					{t("schedules.field.project")}
				</FieldLabel>
				<div className="flex min-w-0 items-center gap-2">
					<span className="flex min-w-0 flex-1 text-sc-sm" data-schedule-cwd>
						{form.cwd ? (
							<PathText path={nameOfBot(form.cwd, device) ?? form.cwd} />
						) : (
							<span className="text-(--sc-text-muted)">{t("schedules.field.noFolder")}</span>
						)}
					</span>
					<Button
						icon={<FolderOpen />}
						onClick={async () => {
							const picked = await pickWorkspaceDirectory({ title: t("schedules.field.project"), device });
							if (picked) set("cwd", picked);
						}}
						size="sm"
						variant="secondary"
					>
						{t("schedules.field.chooseFolder")}
					</Button>
				</div>
				{touched && problem === "cwd" && (
					<span className="mt-1.5 block text-sc-sm text-(--sc-danger)" role="alert">
						{t("schedules.problem.cwd")}
					</span>
				)}
			</div>
			<div aria-labelledby={`${formId}-repeat-label`} role="group">
				<FieldLabel as="span" id={`${formId}-repeat-label`}>
					{t("schedules.field.repeat")}
				</FieldLabel>
				{form.fixed ? (
					<div className="flex flex-col gap-0.5" data-schedule-fixed-trigger>
						<span className="text-sc-md text-(--sc-text)">
							{frequencySummary(form.fixed, path => nameOfBot(path, device))}
						</span>
						<span className="text-sc-xs text-(--sc-text-muted)">{t("schedules.field.triggerFixed")}</span>
					</div>
				) : (
					<div className="flex flex-col gap-2">
						<Select
							aria-label={t("schedules.field.repeat")}
							data-schedule-repeat
							onChange={e => set("kind", e.target.value as TriggerKind)}
							options={TRIGGER_KINDS.map(value => ({ value, label: t(`schedules.repeat.${value}`) }))}
							value={form.kind}
						/>
						{form.kind === "githubRun" ? (
							<GithubRunFields
								error={touched && problem === "event" ? t("schedules.problem.githubRun") : undefined}
								onChange={githubRun => set("githubRun", githubRun)}
								value={form.githubRun}
							/>
						) : form.kind === "webhook" ? (
							<>
								{!form.key && (
									<p className="text-sc-md text-(--sc-text-muted)">{t("schedules.field.webhookHint")}</p>
								)}
								<WebhookFilterFields
									error={touched && problem === "event" ? t("schedules.problem.webhook") : undefined}
									filters={form.filters}
									idPrefix={formId}
									onChange={filters => set("filters", filters)}
								/>
							</>
						) : form.kind === "cron" ? (
							<Input
								data-schedule-cron
								error={touched && problem === "cron" ? t("schedules.problem.cron") : undefined}
								hint={t("schedules.field.cronHint")}
								label={t("schedules.field.cron")}
								mono
								onChange={e => set("cron", e.target.value)}
								placeholder="0 9 * * 1-5"
								value={form.cron}
							/>
						) : form.kind === "interval" ? (
							<div className="flex items-end gap-2">
								<Input
									className="w-24"
									error={touched && problem === "interval" ? t("schedules.problem.interval") : undefined}
									inputMode="numeric"
									label={t("schedules.field.every")}
									max={form.unit === "hours" ? SCHEDULE_MAX_INTERVAL / 60 : SCHEDULE_MAX_INTERVAL}
									min={1}
									onChange={e => set("every", e.target.value)}
									type="number"
									value={form.every}
								/>
								<Select
									aria-label={t("schedules.field.every")}
									onChange={e => set("unit", e.target.value === "hours" ? "hours" : "minutes")}
									options={[
										{ value: "minutes", label: t("schedules.unit.minutes") },
										{ value: "hours", label: t("schedules.unit.hours") },
									]}
									value={form.unit}
								/>
							</div>
						) : (
							<div className="flex flex-col gap-2">
								<Input
									className="w-32"
									error={touched && problem === "time" ? t("schedules.problem.time") : undefined}
									label={t("schedules.field.time")}
									onChange={e => set("time", e.target.value)}
									type="time"
									value={form.time}
								/>
								<fieldset className="flex flex-col gap-1.5">
									<legend className="mb-1.5 text-sc-sm font-medium text-(--sc-text-secondary)">
										{t("schedules.field.days")}
									</legend>
									<div className="flex flex-wrap gap-1" data-schedule-days>
										{days.map((label, day) => {
											const on = form.days.includes(day);
											return (
												<Button
													aria-pressed={on}
													data-schedule-day={day}
													key={label}
													onClick={() =>
														set("days", on ? form.days.filter(item => item !== day) : [...form.days, day])
													}
													size="sm"
													variant={on ? "secondary" : "ghost"}
												>
													{label}
												</Button>
											);
										})}
									</div>
									<p className="text-sc-md text-(--sc-text-muted)">{t("schedules.field.daysHint")}</p>
								</fieldset>
							</div>
						)}
					</div>
				)}
			</div>
			<div>
				<FieldLabel htmlFor={`${formId}-model`}>{t("schedules.field.model")}</FieldLabel>
				<ModelValueSelect
					allowCustom
					groups={modelGroups}
					id={`${formId}-model`}
					kind="model"
					onCommit={value => set("model", value)}
					placeholder={t("schedules.field.modelHint")}
					value={form.model}
				/>
			</div>
			{!form.wakeSession && (
				<>
					<Select
						label={t("schedules.field.thinking")}
						onChange={e => set("thinking", e.target.value as ScheduleThinking | "")}
						options={[
							{ value: "", label: t("schedules.field.thinkingDefault") },
							...SCHEDULE_THINKING_LEVELS.filter(level => level !== "off").map(level => ({
								value: level,
								label: t(`input.thinking.name.${level}`),
							})),
						]}
						value={form.thinking}
					/>
					<CheckRow
						checked={form.worktree}
						className="text-sc-md"
						data-schedule-worktree=""
						label={t("schedules.field.worktree")}
						onChange={e => set("worktree", e.target.checked)}
					/>
				</>
			)}
			<SwitchField
				checked={form.autoApprove}
				description={t("schedules.field.autoApproveDesc")}
				label={t("schedules.field.autoApprove")}
				onCheckedChange={checked => set("autoApprove", checked)}
			/>
			<SwitchField
				checked={form.enabled}
				label={t("schedules.field.enabled")}
				onCheckedChange={checked => set("enabled", checked)}
			/>
			{error && (
				<p className="text-sc-sm text-(--sc-danger)" role="alert">
					{error}
				</p>
			)}
		</FormModal>
	);
}
