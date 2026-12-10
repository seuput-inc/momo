/**
 * Agents › Definitions › agent editor (Sheet lg): create, duplicate or edit a task-agent definition file.
 */

import { ArrowDown, ArrowUp, Check, ExternalLink, FolderOpen, X } from "lucide-react";
import { type ReactNode, useCallback, useEffect, useId, useMemo, useRef, useState } from "react";
import {
	AGENT_THINKING_LEVELS,
	type AgentDraft,
	agentFileName,
	checkAgentName,
	draftErrors,
	READ_ONLY_TOOLS,
	serializeAgentMarkdown,
} from "../../../shared/agent-definition";
import type {
	AgentFileScope,
	ModelRolesResult,
	RpcAgentAuthoringInfo,
	RpcAgentDefinitionInfo,
	RpcSkillsResult,
} from "../../../shared/rpc-types";
import { errorMessage, type InlineFailure, inlineFailure } from "../../lib/error-detail";
import { useFocusedScope } from "../../lib/focused-scope";
import { cx } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { lastRead, rememberRead } from "../../lib/last-read";
import { useTabRpc } from "../../lib/tab-rpc";
import { useFocusedTabDevice } from "../../stores/remote";
import { focusedRuntimeTabId } from "../../stores/session-runtime-context";
import { toastError } from "../../stores/toast";
import {
	Banner,
	Button,
	Card,
	ErrorDetail,
	IconButton,
	Input,
	MenuButton,
	SectionLabel,
	Select,
	Sheet,
	Skeleton,
	SkeletonRows,
	SwitchField,
	TextArea,
	TextEditor,
} from "../common";
import { ModelLabel } from "../settings/ModelLabel";
import { ModelValueSelect } from "../settings/ModelValueSelect";
import { compactModelLabels, compactModelText, modelRefOf } from "../settings/providers/provider-marks";
import { ActionButton, joinSegmentPath, rpcOk, StateTabs, tOptions } from "./shared";

interface AgentAuthoringData {
	info: RpcAgentAuthoringInfo;
	tools: string[];
	roles: Array<{ value: string; name: string; model?: string }>;
	skills: string[];
}

function useAgentAuthoring(enabled: boolean) {
	const rpc = useTabRpc();
	const t = useT();
	const { device, cwd } = useFocusedScope();
	const key = `agent-authoring:${cwd}`;
	const [data, setData] = useState<AgentAuthoringData | null>(() => lastRead<AgentAuthoringData>(device, key) ?? null);
	const [error, setError] = useState<InlineFailure | null>(null);

	const load = useCallback(
		async (isCurrent: () => boolean) => {
			setError(null);
			try {
				const [res, roles, skills] = await Promise.all([
					rpc.getAgentAuthoring(),
					rpc.getModelRoles().then(
						r => rpcOk<ModelRolesResult>(r).roles,
						() => [],
					),
					rpc.getSkills().then(
						r => rpcOk<RpcSkillsResult>(r).skills,
						() => [],
					),
				]);
				if (!isCurrent()) return;
				if (!res.success) return setError(inlineFailure(res, t("agentStudio.editor.loadFailed")));
				const info = res.data as RpcAgentAuthoringInfo;
				const builtin = new Set(info.builtinTools);
				const next: AgentAuthoringData = {
					info,
					tools: [
						...info.builtinTools,
						...new Set(info.registeredTools.filter(tool => !builtin.has(tool)).sort()),
					],
					roles: roles.map(r => ({ value: `@${r.id}`, name: r.name, model: r.model })),
					skills: [...new Set(skills.filter(s => !s.hidden).map(s => s.name))].sort(),
				};
				setData(next);
				rememberRead(device, key, next);
			} catch (cause) {
				if (isCurrent()) setError(inlineFailure(cause, t("agentStudio.editor.loadFailed")));
			}
		},
		[rpc, t, device, key],
	);

	useEffect(() => {
		if (!enabled) return;
		let current = true;
		void load(() => current);
		return () => {
			current = false;
		};
	}, [enabled, load]);

	return { data, error, reload: useCallback(() => void load(() => true), [load]) };
}

export type AgentEditorTarget =
	| { mode: "create"; draft: AgentDraft; scope: AgentFileScope; original?: string }
	| {
			mode: "edit";
			draft: AgentDraft;
			scope: AgentFileScope;
			original: string;
			filePath: string;
			parseError?: string;
	  };

export async function revealAgentFile(filePath: string, action: "open" | "reveal", failedTitle: string) {
	const tabId = focusedRuntimeTabId() ?? undefined;
	const result = await window.omp.system[action === "open" ? "openPath" : "revealPath"](filePath, tabId);
	if (!result.ok) toastError({ title: failedTitle, error: result.error ? result : filePath });
}

export function AgentEditorSheet(p: {
	target: AgentEditorTarget | null;
	definitions: readonly RpcAgentDefinitionInfo[];
	onClose: () => void;
	onSaved: (saved: { name: string; filePath: string }) => void;
}) {
	const t = useT();
	const formId = useId();
	const [saving, setSaving] = useState(false);
	const lastTarget = useRef(p.target);
	const formKey = useRef(0);
	if (p.target && p.target !== lastTarget.current) formKey.current += 1;
	if (p.target) lastTarget.current = p.target;
	const shown = p.target ?? lastTarget.current;
	const authoring = useAgentAuthoring(p.target !== null);
	return (
		<Sheet
			footer={
				<>
					<Button disabled={saving} onClick={p.onClose} variant="ghost">
						{t("common.cancel")}
					</Button>
					<Button disabled={!authoring.data} form={formId} loading={saving} type="submit" variant="primary">
						{t(shown?.mode === "edit" ? "common.save" : "agentStudio.save.create")}
					</Button>
				</>
			}
			onClose={p.onClose}
			open={p.target !== null}
			size="lg"
			title={
				!shown
					? ""
					: shown.mode === "edit"
						? t("agentStudio.editor.titleEdit", { name: shown.draft.name })
						: t("agentStudio.editor.titleNew")
			}
		>
			{shown &&
				(authoring.data ? (
					<AgentEditorForm
						data={authoring.data}
						definitions={p.definitions}
						formId={formId}
						key={formKey.current}
						onSaved={p.onSaved}
						onSavingChange={setSaving}
						target={shown}
					/>
				) : authoring.error ? (
					<Banner
						actions={<ActionButton onClick={authoring.reload}>{t("common.retry")}</ActionButton>}
						title={authoring.error.message}
						variant="danger"
					>
						<ErrorDetail error={authoring.error.cause} />
					</Banner>
				) : (
					<div className="flex flex-col gap-5 py-2">
						<SkeletonRows label={t("common.loading")} widths={[100, 100, 100]} />
						<Skeleton className="h-40 w-full rounded-(--sc-radius-md)" />
					</div>
				))}
		</Sheet>
	);
}

type PatternMode = "off" | "on" | "custom";
type SpawnsMode = "none" | "all" | "custom";

function Section({ title, children }: { title: string; children: ReactNode }) {
	return (
		<section className="flex flex-col gap-4 border-t border-(--sc-line) pt-5 first:border-t-0 first:pt-0">
			<SectionLabel>{title}</SectionLabel>
			{children}
		</section>
	);
}

function ChipGroup(p: {
	label: string;
	hint?: ReactNode;
	options: readonly string[];
	selected: readonly string[];
	onToggle: (option: string) => void;
	actions?: ReactNode;
}) {
	const labelId = useId();
	const all = [...p.options, ...p.selected.filter(o => !p.options.includes(o))];
	return (
		<div className="flex flex-col gap-1.5">
			<div className="flex items-center justify-between gap-2">
				<span className="text-sc-sm font-medium text-(--sc-text-secondary)" id={labelId}>
					{p.label}
				</span>
				{p.actions}
			</div>
			<div aria-labelledby={labelId} className="flex flex-wrap gap-1.5" role="group">
				{all.map(option => {
					const on = p.selected.includes(option);
					return (
						<ActionButton
							aria-pressed={on}
							icon={on ? <Check /> : undefined}
							key={option}
							onClick={() => p.onToggle(option)}
							variant={on ? "secondary" : "ghost"}
						>
							{option}
						</ActionButton>
					);
				})}
			</div>
			{p.hint && <p className="text-sc-sm text-(--sc-text-muted)">{p.hint}</p>}
		</div>
	);
}

function PatternField(p: {
	label: string;
	description: string;
	value: boolean | string;
	onChange: (v: boolean | string) => void;
	placeholder: string;
}) {
	const t = useT();
	const [mode, setMode] = useState<PatternMode>(
		p.value === false || p.value === "" ? "off" : p.value === true ? "on" : "custom",
	);
	const pattern = typeof p.value === "string" ? p.value : "";
	return (
		<div className="flex flex-col gap-2">
			<Select
				hint={p.description}
				label={p.label}
				onChange={e => {
					const next = e.target.value as PatternMode;
					setMode(next);
					p.onChange(next === "off" ? false : next === "on" ? true : pattern);
				}}
				options={tOptions(t, "agentStudio.pattern", ["off", "on", "custom"] as const)}
				value={mode}
			/>
			{mode === "custom" && (
				<Input
					aria-label={t("agentStudio.pattern.inputLabel", { field: p.label })}
					hint={t("agentStudio.pattern.inputHint")}
					mono
					onChange={e => p.onChange(e.target.value)}
					placeholder={p.placeholder}
					spellCheck={false}
					value={pattern}
				/>
			)}
		</div>
	);
}

function ModelListField({
	models,
	roles,
	onChange,
}: {
	models: readonly string[];
	roles: AgentAuthoringData["roles"];
	onChange: (next: string[]) => void;
}) {
	const t = useT();
	const roleByValue = new Map(roles.map(r => [r.value, r]));
	const modelLabels = compactModelLabels(
		[...models.filter(e => !e.startsWith("@")), ...roles.flatMap(r => (r.model ? [r.model] : []))]
			.filter(s => s.includes("/"))
			.map(s => modelRefOf(s)),
	);
	const labelOf = (s: string) => modelLabels.get(s) ?? { name: s };
	const move = (index: number, delta: number) => {
		const next = [...models];
		const [entry] = next.splice(index, 1);
		next.splice(index + delta, 0, entry);
		onChange(next);
	};
	const add = (value: string) => {
		const entry = value.trim();
		if (entry && !models.includes(entry)) onChange([...models, entry]);
	};
	return (
		<div className="flex flex-col gap-1.5">
			<span className="text-sc-sm font-medium text-(--sc-text-secondary)">{t("agentStudio.model.label")}</span>
			{models.length === 0 ? (
				<p className="text-sc-sm text-(--sc-text-muted)">{t("agentStudio.model.empty")}</p>
			) : (
				<Card padding="none">
					<ol className="flex flex-col divide-y divide-(--sc-line)">
						{models.map((entry, index) => {
							const role = roleByValue.get(entry);
							return (
								<li className="flex items-center gap-2 py-1 pr-1 pl-3" key={entry}>
									<span className="w-5 shrink-0 text-sc-xs text-(--sc-text-subtle)">{index + 1}</span>
									<span className="min-w-0 flex-1">
										{role || !entry.includes("/") ? (
											<span className="block truncate font-mono text-sc-sm text-(--sc-text)">{entry}</span>
										) : (
											<span className="block text-sc-sm text-(--sc-text)" title={entry}>
												<ModelLabel label={labelOf(entry)} provider={modelRefOf(entry).provider} />
											</span>
										)}
										{role && (
											<span className="block truncate text-sc-xs text-(--sc-text-muted)">
												{role.model
													? t("agentStudio.model.roleResolved", {
															role: role.name,
															model: compactModelText(labelOf(role.model)),
														})
													: t("agentStudio.model.roleUnset", { role: role.name })}
											</span>
										)}
									</span>
									<IconButton
										disabled={index === 0}
										icon={<ArrowUp />}
										label={t("agentStudio.model.moveUp", { entry })}
										onClick={() => move(index, -1)}
										size="sm"
									/>
									<IconButton
										disabled={index === models.length - 1}
										icon={<ArrowDown />}
										label={t("agentStudio.model.moveDown", { entry })}
										onClick={() => move(index, 1)}
										size="sm"
									/>
									<IconButton
										icon={<X />}
										label={t("agentStudio.model.remove", { entry })}
										onClick={() => onChange(models.filter(item => item !== entry))}
										size="sm"
									/>
								</li>
							);
						})}
					</ol>
				</Card>
			)}
			<div className="flex flex-wrap items-center gap-2">
				<MenuButton
					items={roles.map(r => ({
						id: r.value,
						label: r.name,
						hint: r.value,
						description: r.model,
						disabled: models.includes(r.value),
						onSelect: () => add(r.value),
					}))}
					label={t("agentStudio.model.addRole")}
					size="sm"
					variant="secondary"
				>
					{t("agentStudio.model.addRole")}
				</MenuButton>
				<ModelValueSelect
					ariaLabel={t("agentStudio.model.addModel")}
					kind="model"
					onCommit={add}
					placeholder={t("agentStudio.model.addModel")}
					value=""
				/>
			</div>
			<p className="text-sc-sm text-(--sc-text-muted)">{t("agentStudio.model.hint")}</p>
		</div>
	);
}

function AgentEditorForm(p: {
	target: AgentEditorTarget;
	data: AgentAuthoringData;
	definitions: readonly RpcAgentDefinitionInfo[];
	formId: string;
	onSaved: (saved: { name: string; filePath: string }) => void;
	onSavingChange: (saving: boolean) => void;
}) {
	const { target, data, definitions, formId, onSaved, onSavingChange } = p;
	const t = useT();
	const rpc = useTabRpc();
	const remoteTab = useFocusedTabDevice() !== undefined;
	// Off is no longer offered (#244): a file saved at Off opens on Inherit.
	const [draft, setDraft] = useState<AgentDraft>(() =>
		target.draft.thinkingLevel === "off" ? { ...target.draft, thinkingLevel: "" } : target.draft,
	);
	const [scope, setScope] = useState<AgentFileScope>(target.scope);
	const [spawnsMode, setSpawnsMode] = useState<SpawnsMode>(
		target.draft.spawns === "*" ? "all" : target.draft.spawns.length > 0 ? "custom" : "none",
	);
	const [submitted, setSubmitted] = useState(false);
	const [saveError, setSaveError] = useState<{ message: string; cause?: unknown } | null>(null);
	const errorRef = useRef<HTMLDivElement>(null);
	const instructionsHintId = useId();
	const set = <K extends keyof AgentDraft>(key: K, value: AgentDraft[K]) =>
		setDraft(cur => ({ ...cur, [key]: value }));
	const toggleIn = (list: readonly string[], item: string) =>
		list.includes(item) ? list.filter(e => e !== item) : [...list, item];

	const selfPath = target.mode === "edit" ? target.filePath : undefined;
	const nameCheck = useMemo(
		() => checkAgentName(draft.name, scope, definitions, selfPath),
		[draft.name, scope, definitions, selfPath],
	);
	const errors = draftErrors(draft, nameCheck);
	const visibleErrors = submitted
		? errors
		: {
				...(errors.name && errors.name !== "required" ? { name: errors.name } : {}),
				...(errors.output ? { output: errors.output } : {}),
			};
	const targetPath = joinSegmentPath(
		data.info.dirs[scope],
		agentFileName(draft.name.trim() || t("agentStudio.editor.namePlaceholder")),
	);
	const agentNames = definitions.map(d => d.name).filter(name => name !== draft.name.trim());

	const fail = (message: string, cause?: unknown) => {
		setSaveError({ message, cause });
		requestAnimationFrame(() => errorRef.current?.scrollIntoView({ block: "nearest" }));
	};

	const save = async () => {
		setSubmitted(true);
		if (Object.keys(errors).length > 0) return fail(t("agentStudio.save.fixErrors"));
		onSavingChange(true);
		setSaveError(null);
		try {
			const name = draft.name.trim();
			const trimOpt = (v: boolean | string) => (typeof v === "string" ? v.trim() : v);
			const content = serializeAgentMarkdown(
				{ ...draft, prewalk: trimOpt(draft.prewalk), advisor: trimOpt(draft.advisor) },
				target.original,
			);
			const response = await rpc.writeAgentFile({ scope, name, content, replacePath: selfPath });
			if (!response.success) {
				return fail(
					response.code === "exists" ? t("agentStudio.save.exists", { path: targetPath }) : errorMessage(response),
					response.code === "exists" ? undefined : response,
				);
			}
			const saved = response.data as { filePath?: string } | undefined;
			onSaved({ name, filePath: typeof saved?.filePath === "string" ? saved.filePath : targetPath });
		} catch (cause) {
			fail(errorMessage(cause), cause);
		} finally {
			onSavingChange(false);
		}
	};

	return (
		<form
			className="flex flex-col gap-6"
			id={formId}
			noValidate
			onSubmit={e => {
				e.preventDefault();
				void save();
			}}
		>
			{saveError && (
				<div ref={errorRef}>
					<Banner live title={t("agentStudio.save.failed")} variant="danger">
						{saveError.message}
						<ErrorDetail className="mt-0.5" error={saveError.cause} />
					</Banner>
				</div>
			)}
			{target.mode === "edit" && target.parseError && (
				<Banner title={t("agentStudio.editor.parseErrorTitle")} variant="warning">
					{target.parseError}
				</Banner>
			)}

			<Section title={t("agentStudio.section.basics")}>
				<div className="flex flex-col gap-1.5">
					<span className="text-sc-sm font-medium text-(--sc-text-secondary)">{t("agentStudio.scope.label")}</span>
					<StateTabs
						active={scope}
						ariaLabel={t("agentStudio.scope.label")}
						labelFor={id => t(`agentStudio.scope.${id}`)}
						onChange={setScope}
						values={["user", "project"] as const}
					/>
					<p className="text-sc-sm text-(--sc-text-muted)">{t(`agentStudio.scope.${scope}Hint`)}</p>
					<div className="flex min-w-0 items-center gap-2">
						<code
							className="min-w-0 flex-1 truncate font-mono text-sc-sm text-(--sc-text-secondary)"
							title={targetPath}
						>
							{targetPath}
						</code>
						{target.mode === "edit" && !remoteTab && (
							<>
								<IconButton
									icon={<ExternalLink />}
									label={t("agentStudio.file.open")}
									onClick={() =>
										void revealAgentFile(target.filePath, "open", t("agentStudio.file.openFailed"))
									}
									size="sm"
								/>
								<IconButton
									icon={<FolderOpen />}
									label={t("agentStudio.file.reveal")}
									onClick={() =>
										void revealAgentFile(target.filePath, "reveal", t("agentStudio.file.openFailed"))
									}
									size="sm"
								/>
							</>
						)}
					</div>
				</div>
				<Input
					autoFocus={target.mode === "create"}
					error={visibleErrors.name ? t(`agentStudio.name.error.${visibleErrors.name}`) : undefined}
					hint={
						nameCheck.notice
							? t(`agentStudio.name.notice.${nameCheck.notice.kind}`, { name: draft.name.trim() })
							: t("agentStudio.name.hint")
					}
					label={t("agentStudio.name.label")}
					mono
					onChange={e => set("name", e.target.value)}
					placeholder={t("agentStudio.editor.namePlaceholder")}
					spellCheck={false}
					value={draft.name}
				/>
				<TextArea
					autoGrow
					error={visibleErrors.description ? t("agentStudio.description.required") : undefined}
					hint={t("agentStudio.description.hint")}
					label={t("agentStudio.description.label")}
					onChange={e => set("description", e.target.value)}
					rows={2}
					value={draft.description}
				/>
			</Section>

			<Section title={t("agentStudio.section.instructions")}>
				<div className="flex flex-col gap-1.5">
					<TextEditor
						ariaLabel={t("agentStudio.instructions.label")}
						className="h-80"
						describedBy={instructionsHintId}
						invalid={Boolean(visibleErrors.instructions)}
						language="markdown"
						onChange={v => set("instructions", v)}
						value={draft.instructions}
					/>
					<p
						className={cx(
							"text-sc-sm",
							visibleErrors.instructions ? "text-(--sc-danger)" : "text-(--sc-text-muted)",
						)}
						id={instructionsHintId}
					>
						{t(
							visibleErrors.instructions ? "agentStudio.instructions.required" : "agentStudio.instructions.hint",
						)}
					</p>
				</div>
			</Section>

			<Section title={t("agentStudio.section.capabilities")}>
				<Select
					hint={t(draft.tools === null ? "agentStudio.tools.allHint" : "agentStudio.tools.customHint")}
					label={t("agentStudio.tools.label")}
					onChange={e => set("tools", e.target.value === "all" ? null : [...(draft.tools ?? READ_ONLY_TOOLS)])}
					options={tOptions(t, "agentStudio.tools", ["all", "custom"] as const)}
					value={draft.tools === null ? "all" : "custom"}
				/>
				{draft.tools !== null && (
					<ChipGroup
						actions={
							<div className="flex gap-1">
								<ActionButton onClick={() => set("tools", [...READ_ONLY_TOOLS])} variant="ghost">
									{t("agentStudio.tools.readOnlyPreset")}
								</ActionButton>
								<ActionButton onClick={() => set("tools", [])} variant="ghost">
									{t("agentStudio.tools.clear")}
								</ActionButton>
							</div>
						}
						label={t("agentStudio.tools.selected", { count: draft.tools.length })}
						onToggle={tool => set("tools", toggleIn(draft.tools ?? [], tool))}
						options={data.tools}
						selected={draft.tools}
					/>
				)}
				<Select
					hint={t(`agentStudio.spawns.${spawnsMode}Hint`)}
					label={t("agentStudio.spawns.label")}
					onChange={e => {
						const next = e.target.value as SpawnsMode;
						setSpawnsMode(next);
						set("spawns", next === "all" ? "*" : next === "custom" && draft.spawns !== "*" ? draft.spawns : []);
					}}
					options={tOptions(t, "agentStudio.spawns", ["none", "all", "custom"] as const)}
					value={spawnsMode}
				/>
				{spawnsMode === "custom" && draft.spawns !== "*" && (
					<ChipGroup
						label={t("agentStudio.spawns.pick")}
						onToggle={name => set("spawns", toggleIn(draft.spawns === "*" ? [] : draft.spawns, name))}
						options={agentNames}
						selected={draft.spawns}
					/>
				)}
				<ChipGroup
					hint={t(data.skills.length === 0 ? "agentStudio.skills.none" : "agentStudio.skills.hint")}
					label={t("agentStudio.skills.label")}
					onToggle={skill => set("autoloadSkills", toggleIn(draft.autoloadSkills, skill))}
					options={data.skills}
					selected={draft.autoloadSkills}
				/>
			</Section>

			<Section title={t("agentStudio.section.model")}>
				<ModelListField models={draft.model} onChange={next => set("model", next)} roles={data.roles} />
				<Select
					hint={t("agentStudio.thinking.hint")}
					label={t("agentStudio.thinking.label")}
					onChange={e => set("thinkingLevel", e.target.value)}
					options={[
						{ value: "", label: t("agentStudio.thinking.inherit") },
						...tOptions(
							t,
							"input.thinking.name",
							AGENT_THINKING_LEVELS.filter(level => level !== "off"),
						),
					]}
					value={draft.thinkingLevel}
				/>
				{(
					[
						["prewalk", "@smol"],
						["advisor", "@advisor"],
					] as const
				).map(([key, placeholder]) => (
					<PatternField
						description={t(`agentStudio.${key}.hint`)}
						key={key}
						label={t(`agentStudio.${key}.label`)}
						onChange={v => set(key, v)}
						placeholder={placeholder}
						value={draft[key]}
					/>
				))}
			</Section>

			<Section title={t("agentStudio.section.behavior")}>
				{(["blocking", "readSummarize"] as const).map(key => (
					<SwitchField
						checked={draft[key]}
						description={t(`agentStudio.${key}.hint`)}
						key={key}
						label={t(`agentStudio.${key}.label`)}
						onCheckedChange={v => set(key, v)}
					/>
				))}
				<TextArea
					autoGrow
					error={
						visibleErrors.output
							? visibleErrors.output === "not-object"
								? t("agentStudio.output.notObject")
								: t("agentStudio.output.invalid", { error: visibleErrors.output })
							: undefined
					}
					hint={t("agentStudio.output.hint")}
					label={t("agentStudio.output.label")}
					mono
					onChange={e => set("output", e.target.value)}
					placeholder='{ "properties": { "summary": { "type": "string" } } }'
					rows={3}
					spellCheck={false}
					value={draft.output}
				/>
			</Section>
		</form>
	);
}
