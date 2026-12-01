/**
 * Model setup assistant. Two modes over one live proposal, planned in the renderer by `planRoles` (no model call):
 * full auto (subscription and free models only) opens straight onto its proposal; picked mode lets the person tick
 * the models first (metered ones included). One line per role from `get_model_roles`, the groups side by side on a
 * wide dialog; its reason sits behind ⓘ.
 * Apply writes only the ticked rows and stores what it wrote (for Undo) with the signature "new models or
 * accounts since" is judged against. "Find more evidence" is the one action that spends tokens: it shows its cost
 * first, then runs the research on the focused tab's machine with the model picked beside it (the default role's
 * model unless the person picked another, remembered per machine) and lays its picks over the rules' rows.
 */

import { ExternalLink, Search } from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { ROLE_GROUPS, roleGroup } from "../../../../../resources/gui-bridge/model-role-contracts";
import type { ModelSetupFacts } from "../../../../../resources/gui-bridge/model-setup-contracts";
import { MODEL_SETUP_TIMEOUT_MS, type ModelSetupActivity, type ModelSetupPlan } from "../../../../shared/model-setup";
import { type PlanMode, planRoles, setupSignature } from "../../../../shared/role-plan";
import type { ModelRoleEntry, ModelRolesResult } from "../../../../shared/rpc-types";
import { useUsageReports } from "../../../hooks/use-usage-reports";
import { errorDetail, type InlineFailure, inlineFailure } from "../../../lib/error-detail";
import { cx, formatUsd } from "../../../lib/format";
import { useLang, useT } from "../../../lib/i18n";
import { openExternal } from "../../../lib/open-external";
import { useTabRpc } from "../../../lib/tab-rpc";
import { chosenModelOf, useModelStore } from "../../../stores/model";
import { useFocusedTabDevice } from "../../../stores/remote";
import { useSessionStore } from "../../../stores/session";
import { toast } from "../../../stores/toast";
import { useUiStore } from "../../../stores/ui";
import {
	Badge,
	Button,
	Card,
	Checkbox,
	ErrorDetail,
	InlineNotice,
	Modal,
	SearchField,
	SectionLabel,
	SettingInfo,
	Spinner,
	Tabs,
} from "../../common";
import { ModelLabel } from "../ModelLabel";
import { ModelValueSelect, modelValueGroups } from "../ModelValueSelect";
import { compactModelLabels, groupModelsByProvider } from "../providers/provider-marks";
import { modelRoleName } from "../schema-i18n";
import {
	currentDefaultModel,
	distinctModels,
	loadSetupRecord,
	mergeApplied,
	type ProposalRow,
	parseSetupFacts,
	planRoleInputs,
	RESEARCH_MINUTES,
	reasonText,
	researchEstimate,
	researchPool,
	researchRequest,
	resolveResearchModel,
	type SetupModelOption,
	type SetupModelView,
	type SetupRecord,
	saveSetupRecord,
	setupModelOptions,
	setupModelView,
	usageHeadroom,
	withResearch,
	writable,
} from "./model-setup-logic";

interface SetupData {
	roles: ModelRoleEntry[];
	facts: ModelSetupFacts;
	/** The research model picked on this machine (`modelSetup.researchPick`); null: follow the default role. */
	researchPick: string | null;
}

/** What a finished research run leaves: its plan (laid over the rules' rows) and what it dropped. */
interface Evidence {
	plan: ModelSetupPlan;
	dropped: string[];
}

function formatElapsed(ms: number): string {
	const seconds = Math.max(0, Math.floor(ms / 1000));
	return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
}

export function ModelSetupDialog() {
	const t = useT();
	const { lang } = useLang();
	const tabRpc = useTabRpc();
	// The research runs where the focused tab's omp does; status and cancel go to the same machine.
	const device = useFocusedTabDevice();
	const runDevice = useRef<string | undefined>(undefined);
	const sidecarReady = useSessionStore(state => state.status) === "ready";
	const activeModel = useModelStore(chosenModelOf);
	const providers = useModelStore(state => state.providers);
	const reports = useUsageReports();

	const [data, setData] = useState<SetupData | null>(null);
	const [record, setRecord] = useState<SetupRecord | undefined>();
	const [loadError, setLoadError] = useState<string | null>(null);
	const [mode, setMode] = useState<PlanMode>("full");
	// Undefined until the person touches the checklist: it then follows the full-auto plan's models.
	const [picked, setPicked] = useState<string[] | undefined>();
	const [query, setQuery] = useState("");
	const [ticks, setTicks] = useState<Record<string, boolean>>({});
	const [applying, setApplying] = useState(false);
	const [confirmOpen, setConfirmOpen] = useState(false);
	const [running, setRunning] = useState(false);
	const [startedAt, setStartedAt] = useState(0);
	const [now, setNow] = useState(() => Date.now());
	const [activity, setActivity] = useState<ModelSetupActivity | undefined>();
	const [runError, setRunError] = useState<(InlineFailure & { reply?: string }) | null>(null);
	const [evidence, setEvidence] = useState<Evidence | null>(null);

	// One parallel read: the roles (their candidates are the connected accounts' models), the facts (billing,
	// scores, prices) and this machine's apply record. `current` says whether its answer is still wanted.
	const loadSetup = useCallback(
		async (current: () => boolean) => {
			try {
				const [rolesRes, factsRes, stored, researchPick] = await Promise.all([
					tabRpc.getModelRoles(),
					tabRpc.getModelSetupFacts(),
					loadSetupRecord(device).catch(() => undefined),
					window.omp.modelSetup
						.researchPick(device)
						.then(state => state.pick)
						.catch(() => null),
				]);
				if (!current()) return;
				if (!rolesRes.success) {
					setLoadError(errorDetail(rolesRes));
					return;
				}
				if (!factsRes.success) {
					setLoadError(errorDetail(factsRes));
					return;
				}
				const facts = parseSetupFacts(factsRes.data);
				if (!facts) {
					setLoadError(t("modelSetup.loadFailed"));
					return;
				}
				setLoadError(null);
				setData({ roles: (rolesRes.data as ModelRolesResult).roles, facts, researchPick });
				setRecord(stored);
			} catch (cause) {
				if (current()) setLoadError(cause instanceof Error ? cause.message : String(cause));
			}
		},
		[device, t, tabRpc],
	);
	useEffect(() => {
		if (!sidecarReady) return;
		let cancelled = false;
		void loadSetup(() => !cancelled);
		return () => {
			cancelled = true;
		};
	}, [loadSetup, sidecarReady]);

	// Progress: the clock every second, and the run's latest tool call from its machine.
	useEffect(() => {
		if (!running) return;
		const timer = setInterval(() => {
			setNow(Date.now());
			void window.omp.modelSetup
				.status(runDevice.current)
				.then(status => {
					if (status.activity) setActivity(status.activity);
				})
				.catch(() => {});
		}, 1_000);
		return () => clearInterval(timer);
	}, [running]);

	const roles = data?.roles;
	const facts = data?.facts;
	const options = useMemo(() => (roles && facts ? setupModelOptions(roles, facts) : []), [roles, facts]);
	const defaultModel = useMemo(
		() => (roles ? currentDefaultModel(roles, options, activeModel) : undefined),
		[roles, options, activeModel],
	);
	const roleInputs = useMemo(() => (roles ? planRoleInputs(roles) : []), [roles]);
	const headroom = useMemo(() => usageHeadroom(reports, Date.now()), [reports]);
	const lastApplied = record?.applied?.values;
	const planInput = useMemo(
		() => (facts ? { roles: roleInputs, facts, defaultModel, headroom, lastApplied } : undefined),
		[roleInputs, facts, defaultModel, headroom, lastApplied],
	);
	const fullRows = useMemo(() => (planInput ? planRoles({ ...planInput, mode: "full" }) : []), [planInput]);
	const pickedModels = useMemo(() => picked ?? distinctModels(fullRows), [picked, fullRows]);
	const ruleRows = useMemo(
		() => (planInput && mode === "picked" ? planRoles({ ...planInput, mode, picked: pickedModels }) : fullRows),
		[planInput, mode, pickedModels, fullRows],
	);
	const pool = useMemo(
		() => (facts ? researchPool(options, facts, mode, pickedModels) : []),
		[options, facts, mode, pickedModels],
	);
	const rows = useMemo(
		() => withResearch(ruleRows, evidence?.plan, new Set(pool), roleInputs),
		[ruleRows, evidence, pool, roleInputs],
	);
	const groups = useMemo(() => groupModelsByProvider(options, providers), [options, providers]);
	// The research runs on the person's remembered pick, else on what the default role runs on now.
	const research = useMemo(
		() =>
			resolveResearchModel({
				remembered: data?.researchPick ?? undefined,
				defaultModel: defaultModel ?? ruleRows.find(row => row.role === "default")?.model ?? undefined,
				options,
			}),
		[data?.researchPick, defaultModel, ruleRows, options],
	);
	const researchModel = research.model;
	// Every model of the offered list is labelled over the whole list, so look-alikes carry their suffix wherever a
	// model appears here (role targets, the checklist, the research picker, the sentences) as in the other pickers.
	const labels = useMemo(
		() =>
			compactModelLabels(
				options.map(option => ({
					provider: option.provider,
					id: option.selector.slice(option.provider.length + 1),
					name: option.label,
				})),
			),
		[options],
	);
	// The research can run on any chat model offered, metered ones too; rows read as every model list beside a mark.
	const researchGroups = useMemo(
		() =>
			modelValueGroups(
				options
					.filter(option => option.kind === "chat")
					.map(option => ({
						provider: option.provider,
						id: option.selector.slice(option.provider.length + 1),
						name: option.label,
					})),
				providers,
				labels,
			),
		[options, providers, labels],
	);

	const providerName = (id: string) => providers.find(provider => provider.id === id)?.name ?? id;
	// `hint` is stock's name for a model outside the offered list (an image model, a role's fallback).
	const viewOf = (selector: string | undefined, hint?: string) =>
		selector
			? setupModelView(
					selector,
					labels,
					options.find(option => option.selector === selector)?.label || facts?.models[selector]?.name || hint,
				)
			: undefined;
	const textOf = (selector: string | undefined) => viewOf(selector)?.text ?? "";
	const isTicked = (row: ProposalRow) => writable(row) && (ticks[row.role] ?? row.checked);

	const changeMode = (next: string) => {
		setMode(next === "picked" ? "picked" : "full");
		setTicks({});
	};
	const togglePicked = (selector: string, checked: boolean) => {
		setPicked(current => {
			const base = current ?? pickedModels;
			return checked
				? [...base.filter(value => value !== selector), selector]
				: base.filter(value => value !== selector);
		});
		setTicks({});
	};

	const close = () => {
		if (running) void window.omp.modelSetup.abort(runDevice.current).catch(() => false);
		useUiStore.getState().closeModelSetup();
	};

	const pickResearchModel = (selector: string) => {
		// Picking the default role's model (or "use the default") forgets the pick: it then follows the role.
		const pick = selector === "" || selector === defaultModel ? null : selector;
		setData(current => (current ? { ...current, researchPick: pick } : current));
		void window.omp.modelSetup.setResearchPick(pick, device).catch(() => {});
	};

	const runResearch = async () => {
		if (!facts || !roles || !researchModel) return;
		const request = researchRequest({
			researchModel,
			...(defaultModel ? { defaultModel } : {}),
			pool,
			facts,
			roles,
			rows: ruleRows,
			// The research answers in the UI language, named in English ("Japanese", "Chinese (Taiwan)").
			language: new Intl.DisplayNames(["en"], { type: "language" }).of(lang) ?? "English",
		});
		runDevice.current = device;
		setConfirmOpen(false);
		setRunError(null);
		setActivity(undefined);
		setStartedAt(Date.now());
		setNow(Date.now());
		setRunning(true);
		try {
			const result = await window.omp.modelSetup.run(request, device);
			if (result.success) {
				setEvidence({ plan: result.plan, dropped: result.dropped });
				setTicks({});
			} else if (!result.cancelled) {
				setRunError({ ...inlineFailure(result, t("modelSetup.research.failed")), reply: result.reply });
			}
		} catch (cause) {
			setRunError(inlineFailure(cause, t("modelSetup.research.failed")));
		} finally {
			setRunning(false);
		}
	};

	const cancel = () => {
		void window.omp.modelSetup.abort(runDevice.current).catch(() => false);
	};

	const apply = async () => {
		if (!data) return;
		setApplying(true);
		const writes = rows.flatMap(row =>
			row.model !== null && isTicked(row) ? [{ role: row.role, model: row.model }] : [],
		);
		const signature = setupSignature(roleInputs, data.facts);
		const previous = record;
		if (writes.length === 0) {
			// Nothing to write: the person has seen this setup, so "new models or accounts" starts from now.
			await saveSetupRecord(device, {
				...(previous?.applied ? { applied: previous.applied } : {}),
				signature,
			}).catch(() => {});
			setApplying(false);
			toast({ variant: "info", message: t("modelSetup.apply.nothing") });
			useUiStore.getState().closeModelSetup();
			return;
		}
		const at = Date.now();
		await saveSetupRecord(device, {
			applied: mergeApplied(previous?.applied, data.roles, writes, at),
			signature,
		}).catch(() => {});
		const failures: Array<{ role: string; error: unknown }> = [];
		for (const write of writes) {
			try {
				const res = await tabRpc.setModelRole(write.role, write.model);
				if (!res.success) failures.push({ role: write.role, error: res });
			} catch (error) {
				failures.push({ role: write.role, error });
			}
		}
		if (failures.length > 0) {
			const written = writes.filter(write => !failures.some(failure => failure.role === write.role));
			await saveSetupRecord(
				device,
				written.length > 0
					? { applied: mergeApplied(previous?.applied, data.roles, written, at), signature }
					: previous,
			).catch(() => {});
			setApplying(false);
			toast({
				variant: "error",
				title: t("modelSetup.apply.failedTitle"),
				message: t("modelSetup.apply.partial", { count: written.length, failed: failures.length }),
				detail: failures.map(failure => `${failure.role}: ${errorDetail(failure.error)}`).join("\n"),
			});
			// What the roles hold now differs from what was planned: read them again.
			setTicks({});
			void loadSetup(() => true);
			return;
		}
		setApplying(false);
		toast({ variant: "success", message: t("modelSetup.apply.done", { count: writes.length }) });
		useUiStore.getState().closeModelSetup();
	};

	const visibleGroups = groups
		.map(group => ({
			...group,
			models: group.models.filter(option =>
				query.trim()
					? `${option.label} ${option.selector}`.toLowerCase().includes(query.trim().toLowerCase())
					: true,
			),
		}))
		.filter(group => group.models.length > 0);
	const rowGroups = ROLE_GROUPS.map(group => ({
		id: group.id,
		rows: rows.filter(
			row => roleGroup(row.role, roles?.find(role => role.id === row.role)?.section ?? "chat") === group.id,
		),
	})).filter(group => group.rows.length > 0);
	const canResearch = sidecarReady && data !== null && researchModel !== undefined && pool.length > 0 && !running;
	const estimate = facts && researchModel ? researchEstimate(facts, researchModel) : undefined;

	const footer = running ? (
		<Button onClick={cancel} variant="danger">
			{t("modelSetup.research.cancel")}
		</Button>
	) : (
		<>
			<div className="mr-auto flex min-w-0 items-center gap-1" data-model-setup-evidence>
				<Button
					aria-expanded={confirmOpen}
					disabled={!canResearch}
					icon={<Search />}
					onClick={() => setConfirmOpen(open => !open)}
					variant="ghost"
				>
					{t("modelSetup.evidence.open")}
				</Button>
				{researchModel !== undefined && (
					<ModelValueSelect
						ariaLabel={t("modelSetup.evidence.model", { model: textOf(researchModel) })}
						clearable={research.remembered}
						clearLabel={t("modelSetup.evidence.useDefault", {
							model: textOf(defaultModel),
						})}
						compact
						disabled={!sidecarReady || data === null}
						groups={researchGroups}
						kind="model"
						notice={
							research.unavailable !== undefined
								? // The pick is gone from the catalog: its selector is the one thing that still names it.
									t("modelSetup.evidence.modelGone", { model: research.unavailable })
								: undefined
						}
						onCommit={pickResearchModel}
						value={researchModel}
					/>
				)}
			</div>
			<Button onClick={close} variant="ghost">
				{t("common.cancel")}
			</Button>
			<Button
				disabled={!sidecarReady || data === null || applying}
				loading={applying}
				onClick={() => void apply()}
				variant="primary"
			>
				{t("modelSetup.review.apply")}
			</Button>
		</>
	);

	return (
		<Modal footer={footer} onClose={close} open size="lg" title={t("modelSetup.title")}>
			<div className="@container space-y-2.5" data-model-setup-mode={mode}>
				{!sidecarReady && <InlineNotice title={t("modelSetup.notConnected")} tone="info" />}
				{loadError !== null && <InlineNotice detail={loadError} title={t("modelSetup.loadFailed")} tone="danger" />}

				{data === null && sidecarReady && loadError === null && (
					<div className="flex justify-center py-10">
						<Spinner />
					</div>
				)}

				{data !== null && (
					<>
						<div className="flex items-center gap-5 [--hit-gap-x:20px]">
							<Tabs
								ariaLabel={t("modelSetup.mode.label")}
								onChange={changeMode}
								tabs={[
									{ id: "full", label: t("modelSetup.mode.full") },
									{ id: "picked", label: t("modelSetup.mode.picked") },
								]}
								activeId={mode}
								compact
								variant="segmented"
							/>
							<SettingInfo
								text={t(mode === "full" ? "modelSetup.mode.fullInfo" : "modelSetup.mode.pickedInfo")}
							/>
						</div>

						{mode === "picked" &&
							(options.length === 0 ? (
								<InlineNotice title={t("modelSetup.pick.none")} tone="warning" />
							) : (
								<div className="space-y-1.5">
									<div className="flex items-center gap-3">
										<SearchField
											className="min-w-0 flex-1"
											label={t("modelSetup.pick.filter")}
											onValueChange={setQuery}
											placeholder={t("modelSetup.pick.filter")}
											value={query}
										/>
										<span
											className="shrink-0 text-sc-sm tabular-nums text-(--sc-text-muted)"
											data-model-setup-count
										>
											{t("modelSetup.pick.count", { count: pickedModels.length })}
										</span>
									</div>
									<Card className="max-h-64 space-y-0.5 overflow-y-auto px-2 py-1" padding="none">
										{visibleGroups.map(group => (
											<div
												aria-labelledby={`model-setup-provider-${group.provider}`}
												className="flex flex-col @md:flex-row @md:items-start @md:gap-x-3"
												key={group.provider}
												role="group"
											>
												<span
													className="shrink-0 truncate pt-1 text-sc-xs font-medium tracking-wide text-(--sc-text-muted) uppercase @md:w-24"
													id={`model-setup-provider-${group.provider}`}
													title={providerName(group.provider)}
												>
													{providerName(group.provider)}
												</span>
												<div className="flex min-w-0 flex-1 flex-wrap gap-x-1">
													{group.models.map(option => (
														<ModelCheckbox
															checked={pickedModels.includes(option.selector)}
															disabled={running}
															isDefault={option.selector === defaultModel}
															key={option.selector}
															onChange={checked => togglePicked(option.selector, checked)}
															option={option}
															view={setupModelView(option.selector, labels, option.label)}
														/>
													))}
												</div>
											</div>
										))}
									</Card>
								</div>
							))}

						{confirmOpen && researchModel && estimate && (
							<Card
								className="flex flex-wrap items-center gap-x-3 gap-y-2 text-sc-sm text-(--sc-text-secondary)"
								data-model-setup-confirm
								padding="sm"
								role="group"
							>
								<span className="min-w-0 flex-1">
									{t("modelSetup.evidence.confirm", {
										model: textOf(researchModel),
										cost:
											estimate.billing === "subscription"
												? t("modelSetup.evidence.costSubscription")
												: estimate.billing === "free"
													? t("modelSetup.evidence.costFree")
													: estimate.usd !== undefined
														? t("modelSetup.evidence.costBilled", { usd: formatUsd(estimate.usd) })
														: t("modelSetup.evidence.costBilledUnknown"),
										minutes: RESEARCH_MINUTES,
									})}
								</span>
								<Button onClick={() => void runResearch()} size="sm" variant="primary">
									{t("modelSetup.evidence.run")}
								</Button>
							</Card>
						)}

						{running && (
							<div className="space-y-2" role="status">
								<div className="flex items-center gap-3">
									<Spinner />
									<div className="min-w-0">
										<p className="truncate text-sc-md font-medium text-(--sc-text)">
											{t("modelSetup.research.running", { model: textOf(researchModel) })}
										</p>
										<p className="text-sc-sm tabular-nums text-(--sc-text-muted)">
											{t("modelSetup.research.elapsed", {
												elapsed: formatElapsed(now - startedAt),
												limit: formatElapsed(MODEL_SETUP_TIMEOUT_MS),
											})}
										</p>
									</div>
								</div>
								<p className="truncate text-sc-sm text-(--sc-text-secondary)" data-model-setup-activity>
									{activity ? activityLine(t, activity) : t("modelSetup.research.starting")}
								</p>
							</div>
						)}
						{!running && runError && (
							<div
								className="rounded-(--sc-radius-md) border border-(--sc-danger)/40 p-3 text-sc-sm"
								role="alert"
							>
								<p className="text-(--sc-danger)">{runError.message}</p>
								<ErrorDetail className="mt-1" error={runError.cause} />
								{runError.reply && (
									<pre className="mt-2 max-h-40 overflow-y-auto font-mono text-sc-xs break-words whitespace-pre-wrap text-(--sc-text-muted)">
										{runError.reply}
									</pre>
								)}
							</div>
						)}

						{/* One grid for every role: a group's heading takes a row of its own, its roles then fill two or three
						    columns as the dialog widens; the phone keeps one column. */}
						<div className="grid grid-cols-1 gap-x-4 @2xl:grid-cols-2 @5xl:grid-cols-3 [html[data-input=touch]_&]:gap-y-0.5">
							{rowGroups.map((group, index) => (
								<section className="contents" data-model-setup-group={group.id} key={group.id}>
									<SectionLabel className={cx("col-span-full", index > 0 && "pt-1.5")}>
										{t(`modelRoles.group.${group.id}`)}
									</SectionLabel>
									<ul className="contents">
										{group.rows.map(row => (
											<RoleRow
												key={row.role}
												viewOf={viewOf}
												mode={mode}
												onTick={checked => setTicks(current => ({ ...current, [row.role]: checked }))}
												role={roles?.find(role => role.id === row.role)}
												row={row}
												ticked={isTicked(row)}
												keepsDefault={row.model !== null && row.model === defaultModel}
											/>
										))}
									</ul>
								</section>
							))}
						</div>

						{evidence && (
							<div className="space-y-2">
								{evidence.plan.notes && (
									<p className="text-sc-sm text-(--sc-text-secondary)">{evidence.plan.notes}</p>
								)}
								{evidence.dropped.length > 0 && (
									<InlineNotice
										detail={evidence.dropped.join("; ")}
										title={t("modelSetup.review.dropped", { count: evidence.dropped.length })}
										tone="info"
									/>
								)}
								{evidence.plan.sources.length > 0 && (
									<div>
										<SectionLabel className="pb-1">{t("modelSetup.review.sources")}</SectionLabel>
										<ul className="space-y-1">
											{evidence.plan.sources.map(source => (
												<li key={source.url}>
													<a
														className="inline-flex max-w-full items-center gap-1 text-sc-sm text-(--sc-accent) hover:underline"
														href={source.url}
														onClick={event => {
															event.preventDefault();
															openExternal(source.url);
														}}
														title={source.url}
													>
														<span className="truncate">{source.title}</span>
														<ExternalLink aria-hidden className="size-3 shrink-0" />
													</a>
												</li>
											))}
										</ul>
									</div>
								)}
							</div>
						)}
					</>
				)}
			</div>
		</Modal>
	);
}

function activityLine(
	t: (key: string, params?: Record<string, string>) => string,
	activity: ModelSetupActivity,
): string {
	const key =
		activity.tool === "web_search"
			? "modelSetup.research.searching"
			: activity.tool === "read"
				? "modelSetup.research.reading"
				: "modelSetup.research.tool";
	return t(key, { tool: activity.tool, detail: activity.detail ?? "" }).trim();
}

/**
 * One role, one line: tick · role · → · model · state · ⓘ (the reason). A role left to stock shows what it runs on now;
 * a role already on the planned model reads "unchanged"; one the person set by hand is unticked and says so.
 */
function RoleRow({
	row,
	role,
	mode,
	ticked,
	keepsDefault,
	viewOf,
	onTick,
}: {
	row: ProposalRow;
	role: ModelRoleEntry | undefined;
	mode: PlanMode;
	ticked: boolean;
	keepsDefault: boolean;
	viewOf: (selector: string | undefined, hint?: string) => SetupModelView | undefined;
	onTick: (checked: boolean) => void;
}) {
	const t = useT();
	const { lang } = useLang();
	const name = role ? modelRoleName(lang, role.name) : row.role;
	const stock = row.model === null;
	const unchanged = !stock && !writable(row);
	const effective = viewOf(role?.effective?.model, role?.effective?.name);
	const reason = [
		reasonText(t, row, {
			mode,
			keepsDefault,
			...(row.research !== undefined ? { research: row.research } : {}),
		}),
		row.manual ? t("modelSetup.reason.manual") : "",
	]
		.filter(Boolean)
		.join(" ");
	const view = stock ? effective : viewOf(row.model ?? undefined);
	return (
		<li
			className={cx(
				"flex min-h-7 items-center gap-1.5 rounded-(--sc-radius-sm) px-1 text-sc-sm hover:bg-(--sc-hover) [html[data-input=touch]_&]:min-h-9",
				stock && "opacity-80",
			)}
			data-model-setup-role={row.role}
			data-model-setup-state={stock ? "stock" : unchanged ? "unchanged" : row.manual ? "manual" : "plan"}
		>
			{/* The label carries the checkbox's touch reach, and a tap on the role's name ticks it too. */}
			<label className="flex w-27 shrink-0 items-center gap-2 self-stretch">
				{stock ? (
					<span aria-hidden className="size-4 shrink-0" />
				) : (
					<Checkbox
						aria-label={t("modelSetup.row.select", { role: name })}
						checked={ticked}
						data-model-setup-tick={row.role}
						disabled={unchanged}
						onChange={event => onTick(event.target.checked)}
					/>
				)}
				<span className="min-w-0 leading-tight font-medium break-keep text-(--sc-text)">{name}</span>
			</label>
			<span aria-hidden className="shrink-0 text-(--sc-text-muted)">
				→
			</span>
			<span
				className={cx("flex min-w-0 flex-1", stock || unchanged ? "text-(--sc-text-muted)" : "text-(--sc-text)")}
				data-model-setup-model
				title={view?.title}
			>
				{view ? <ModelLabel label={view.label} provider={view.provider} /> : t("modelSetup.row.noModel")}
			</span>
			{stock ? (
				<Badge className="shrink-0" variant="muted">
					{t("modelSetup.row.stock")}
				</Badge>
			) : unchanged ? (
				<Badge className="shrink-0" variant="muted">
					{t("modelSetup.row.unchanged")}
				</Badge>
			) : row.manual ? (
				<Badge className="shrink-0" variant="muted">
					{t("modelSetup.row.manual")}
				</Badge>
			) : null}
			<SettingInfo text={reason} />
		</li>
	);
}

function ModelCheckbox({
	option,
	view,
	checked,
	disabled,
	isDefault,
	onChange,
}: {
	option: SetupModelOption;
	view: SetupModelView;
	checked: boolean;
	disabled: boolean;
	isDefault: boolean;
	onChange: (checked: boolean) => void;
}) {
	const t = useT();
	return (
		<label
			className={cx(
				"flex min-h-7 items-center gap-2 rounded-(--sc-radius-sm) px-1 hover:bg-(--sc-hover) [html[data-input=touch]_&]:min-h-9",
				disabled && "opacity-60",
			)}
			title={view.title}
		>
			<Checkbox
				checked={checked}
				data-model-setup-model={option.selector}
				disabled={disabled}
				onChange={event => onChange(event.target.checked)}
			/>
			<ModelLabel label={view.label} provider={view.provider} />
			{isDefault && <Badge variant="success">{t("modelSetup.pick.default")}</Badge>}
			{option.billing === "metered" && (
				<Badge className="shrink-0" variant="muted">
					{t("modelSetup.pick.metered")}
				</Badge>
			)}
		</label>
	);
}
