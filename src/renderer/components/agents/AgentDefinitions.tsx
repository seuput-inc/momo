/**
 * Agents › Definitions: workspace/user/bundled agent roster with enable/disable, model and prewalk overrides,
 * authoring editor, template gallery, and role-model migration dialog.
 */

import {
	ChevronRight,
	Copy,
	ExternalLink,
	FolderOpen,
	LayoutTemplate,
	MoreHorizontal,
	Pencil,
	Plus,
	Trash2,
	Users,
} from "lucide-react";
import { memo, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { type AgentDraft, draftFromFields, emptyAgentDraft, splitFrontmatter } from "../../../shared/agent-definition";
import {
	type ModelLineEdit,
	replaceModelLine,
	type TemplateModelOffer,
	templateModelOffer,
} from "../../../shared/agent-template-migration";
import { AGENT_TEMPLATES, type AgentTemplate, templateDraft } from "../../../shared/agent-templates";
import type {
	AgentFileScope,
	RpcAgentDefinitionDetail,
	RpcAgentDefinitionInfo,
	RpcAgentFileContent,
	RpcAgentTemplatesInstallResult,
	RpcResponse,
} from "../../../shared/rpc-types";
import { cx } from "../../lib/format";
import { useLang, useT } from "../../lib/i18n";
import { isImeKeyEvent } from "../../lib/ime";
import { useTabRpc } from "../../lib/tab-rpc";
import { useFocusedTabDevice } from "../../stores/remote";
import { useSessionStore } from "../../stores/session";
import { useSubagentsStore } from "../../stores/subagents";
import { toast, toastError } from "../../stores/toast";
import {
	Badge,
	Button,
	Card,
	ConfirmDialog,
	type ContextMenuItem,
	EmptyState,
	Input,
	MenuButton,
	SearchField,
	Select,
	Sheet,
	SkeletonRows,
	Switch,
} from "../common";
import { AgentEditorSheet, type AgentEditorTarget, revealAgentFile } from "./AgentEditorSheet";
import {
	ActionButton,
	agentSourceLabel,
	ErrorEmpty,
	FormModal,
	MetaGrid,
	RefreshButton,
	rpcOk,
	StateTabs,
	tOptions,
	useAction,
} from "./shared";

type DefinitionAction = "edit" | "duplicate" | "open" | "reveal" | "delete";
type PrewalkState = "default" | "on" | "off";
type SourceFilter = "all" | RpcAgentDefinitionInfo["source"];

interface DefinitionEntry extends Partial<RpcAgentDefinitionInfo> {
	name: string;
}
interface AgentSettingsState {
	disabledAgents: string[];
	modelOverrides: Record<string, string>;
	prewalkOverrides: Record<string, string>;
	definitions: RpcAgentDefinitionInfo[];
}
interface ModelUpdateTarget {
	name: string;
	scope: AgentFileScope;
	filePath: string;
	offer: TemplateModelOffer;
	edit: ModelLineEdit;
}

const PREWALK_STATES: readonly PrewalkState[] = ["default", "on", "off"];
const SOURCE_FILTERS: readonly SourceFilter[] = ["all", "project", "user", "bundled"];
const SETTINGS_PATHS = ["task.disabledAgents", "task.agentModelOverrides", "task.agentPrewalk"] as const;
const isRecord = (v: unknown): v is Record<string, unknown> => typeof v === "object" && v !== null && !Array.isArray(v);
const stringRecord = (v: unknown): Record<string, string> =>
	isRecord(v)
		? Object.fromEntries(Object.entries(v).filter((e): e is [string, string] => typeof e[1] === "string"))
		: {};
const prewalkStateOf = (overrides: Record<string, string>, name: string): PrewalkState => {
	const v = overrides[name]?.trim().toLowerCase();
	return v === "on" || v === "off" ? v : "default";
};

function pickAgentSettings(data: unknown, rawDefs: unknown): AgentSettingsState {
	const raw = (rawDefs as { agents?: unknown } | undefined)?.agents;
	const definitions = Array.isArray(raw)
		? raw.filter(
				(a): a is RpcAgentDefinitionInfo =>
					isRecord(a) &&
					typeof a.name === "string" &&
					typeof a.description === "string" &&
					(a.source === "bundled" || a.source === "user" || a.source === "project"),
			)
		: [];
	const values = (data as { values?: Record<string, unknown> } | undefined)?.values ?? {};
	const disabled = values["task.disabledAgents"];
	const prewalk = values["task.agentPrewalk"];
	const modelOverrides = stringRecord(values["task.agentModelOverrides"]);
	for (const a of definitions) if (a.overrideModel !== undefined) modelOverrides[a.name] = a.overrideModel;
	return {
		disabledAgents: Array.isArray(disabled) ? disabled.filter((v): v is string => typeof v === "string") : [],
		modelOverrides,
		prewalkOverrides:
			isRecord(prewalk) && Object.values(prewalk).every(v => typeof v === "string")
				? (prewalk as Record<string, string>)
				: {},
		definitions,
	};
}

function useAgentSettings() {
	const t = useT();
	const ready = useSessionStore(s => s.status) === "ready";
	const [state, setState] = useState<AgentSettingsState | null>(null);
	const [error, setError] = useState<string | null>(null);
	const [loading, setLoading] = useState(false);
	const [busy, setBusy] = useState(false);
	const stateRef = useRef<AgentSettingsState | null>(null);
	const setBoth = useCallback((next: AgentSettingsState | null) => {
		stateRef.current = next;
		setState(next);
	}, []);

	const load = useCallback(
		async (silent: boolean) => {
			if (!ready) {
				setError(t("agentHub.notConnected"));
				return setLoading(false);
			}
			if (!silent) {
				setLoading(true);
				setError(null);
			}
			try {
				const [settings, defs] = await Promise.all([
					window.omp.rpc.getSettings([...SETTINGS_PATHS]),
					window.omp.rpc.getAgentDefinitions(),
				]);
				const failed = !settings.success ? settings.error : !defs.success ? defs.error : null;
				if (failed) {
					if (!silent) setError(failed);
				} else {
					setBoth(pickAgentSettings(settings.data, defs.data));
					if (!silent) setError(null);
				}
			} catch (cause) {
				if (!silent) setError(String(cause));
			} finally {
				if (!silent) setLoading(false);
			}
		},
		[ready, t, setBoth],
	);

	useEffect(() => {
		void load(false);
	}, [load]);

	const mutate = useCallback(
		async (optimistic: AgentSettingsState, action: () => Promise<RpcResponse>) => {
			if (!ready) return setError(t("agentHub.notConnected"));
			const prev = stateRef.current;
			setBoth(optimistic);
			setBusy(true);
			try {
				rpcOk(await action());
			} catch (cause) {
				setBoth(prev);
				toastError({ title: t("agentHub.actionFailed"), error: cause });
				void load(true);
			} finally {
				setBusy(false);
			}
		},
		[ready, t, load, setBoth],
	);

	return { state, error, loading, busy, ready, refresh: useCallback(() => void load(false), [load]), mutate };
}

function copyName(name: string, taken: readonly string[]): string {
	const used = new Set(taken.map(e => e.toLowerCase()));
	for (let i = 1; ; i++) {
		const candidate = i === 1 ? `${name}-copy` : `${name}-copy-${i}`;
		if (!used.has(candidate.toLowerCase())) return candidate;
	}
}

function ModelUpdateDialog(p: { target: ModelUpdateTarget | null; onClose: () => void; onDone: () => void }) {
	const t = useT();
	const rpc = useTabRpc();
	const { busy, run } = useAction<"update">();
	const target = p.target;
	return (
		<FormModal
			busy={busy === "update"}
			cancelAutoFocus
			onClose={p.onClose}
			onConfirm={() => {
				if (!target) return;
				const { scope, name, edit, filePath } = target;
				void run(
					"update",
					async () =>
						rpcOk(await rpc.writeAgentFile({ scope, name, content: edit.content, replacePath: filePath })),
					{
						errorTitle: t("agentHub.actionFailed"),
						success: { title: t("agentHub.defs.roleModel.done", { name }), message: filePath },
						onSuccess: () => {
							p.onDone();
							p.onClose();
						},
					},
				);
			}}
			open={target !== null}
			submitDisabled={busy === "update"}
			submitLabel={t("agentHub.defs.roleModel.confirm")}
			title={t("agentHub.defs.roleModel.title", { name: target?.name ?? "" })}
		>
			{target && (
				<div className="flex flex-col gap-3">
					<p className="text-sc-sm break-all text-(--sc-text-muted)">{target.filePath}</p>
					<Card className="overflow-hidden" padding="none">
						{(
							[
								[
									target.edit.before,
									"-",
									"removed",
									"bg-(--sc-danger-soft) text-(--sc-text-secondary)",
									"text-(--sc-danger)",
								],
								[
									target.edit.after,
									"+",
									"added",
									"bg-(--sc-success-soft) text-(--sc-text)",
									"text-(--sc-success)",
								],
							] as const
						).map(([lines, sign, key, rowCls, signCls]) => (
							<div className={`flex gap-2 px-3 py-1.5 ${rowCls}`} key={sign}>
								<span aria-hidden className={signCls}>
									{sign}
								</span>
								<span className="sr-only">{t(`agentHub.defs.roleModel.${key}`)}</span>
								<pre className="min-w-0 flex-1 font-mono text-sc-sm break-all whitespace-pre-wrap">{lines}</pre>
							</div>
						))}
					</Card>
					<p className="text-sc-sm text-(--sc-text-secondary)">{t("agentHub.defs.roleModel.only")}</p>
					{!target.offer.legacy && (
						<p className="text-sc-sm text-(--sc-warning)">{t("agentHub.defs.roleModel.edited")}</p>
					)}
				</div>
			)}
		</FormModal>
	);
}

function TemplateGallery(p: {
	open: boolean;
	definitions: readonly RpcAgentDefinitionInfo[];
	onClose: () => void;
	onCustomize: (template: AgentTemplate, scope: AgentFileScope) => void;
	onInstalled: () => void;
}) {
	const t = useT();
	const { lang } = useLang();
	const rpc = useTabRpc();
	const [scope, setScope] = useState<AgentFileScope>("user");
	const { busy, run } = useAction<"install">();
	const byName = new Map(p.definitions.map(d => [d.name, d]));
	return (
		<Sheet
			footer={
				<>
					<div className="mr-auto w-44">
						<Select
							aria-label={t("agentStudio.scope.label")}
							onChange={e => setScope(e.target.value as AgentFileScope)}
							options={tOptions(t, "agentStudio.scope", ["user", "project"] as const)}
							value={scope}
						/>
					</div>
					<Button
						loading={busy === "install"}
						onClick={() =>
							void run(
								"install",
								async () => {
									const res = rpcOk<RpcAgentTemplatesInstallResult>(await rpc.installAgentTemplates(scope));
									toast({
										variant: res.installed.length > 0 ? "success" : "info",
										title: t("agentStudio.gallery.added", { count: res.installed.length }),
										message:
											res.skipped.length > 0
												? t("agentStudio.gallery.skipped", { names: res.skipped.join(", ") })
												: res.dir,
									});
									p.onInstalled();
									p.onClose();
								},
								{ errorTitle: t("agentStudio.gallery.addFailed") },
							)
						}
						variant="primary"
					>
						{t("agentStudio.gallery.addAll", { count: AGENT_TEMPLATES.length })}
					</Button>
				</>
			}
			onClose={p.onClose}
			open={p.open}
			size="md"
			title={t("agentStudio.gallery.title")}
		>
			<ul className="-my-1 divide-y divide-(--sc-line)">
				{AGENT_TEMPLATES.map(template => {
					const existing = byName.get(template.name);
					return (
						<li className="flex items-start gap-3 py-3.5" key={template.name}>
							<div className="min-w-0 flex-1">
								<div className="flex flex-wrap items-center gap-2">
									<h3 className="text-sc-md font-medium text-(--sc-text)">{template.title[lang]}</h3>
									{existing && (
										<Badge variant="success">
											{t("agentStudio.gallery.exists", { source: agentSourceLabel(t, existing.source) })}
										</Badge>
									)}
								</div>
								<p className="mt-0.5 text-sc-sm text-(--sc-text-muted)">{template.summary[lang]}</p>
								<p className="mt-1 text-sc-md text-(--sc-text-subtle)">
									<span className="font-mono">{template.name}</span>
									{` · ${template.model.join(" → ")} · ${t(`input.thinking.name.${template.thinkingLevel}`)} · ${t("agentStudio.gallery.toolCount", { count: template.tools.length })}`}
								</p>
							</div>
							<ActionButton onClick={() => p.onCustomize(template, scope)}>
								{t("agentStudio.gallery.customize")}
							</ActionButton>
						</li>
					);
				})}
			</ul>
		</Sheet>
	);
}

function DefinitionDetails({
	entry,
	override,
	prewalk,
}: {
	entry: DefinitionEntry;
	override?: string;
	prewalk: PrewalkState;
}) {
	const t = useT();
	const yesNo = (v: boolean | undefined) => (v === undefined ? undefined : t(v ? "common.yes" : "common.no"));
	const session = t("agentHub.defs.modelSession");
	let output: string | undefined;
	if (entry.output !== undefined) {
		try {
			output = JSON.stringify(entry.output);
		} catch {
			output = String(entry.output);
		}
	}
	const rawRows: Array<readonly [string, string | undefined]> = [
		["path", entry.filePath],
		["defaultPattern", entry.defaultPatterns?.join(", ") || session],
		["defaultResolved", entry.defaultResolved],
		["effectivePattern", override || entry.effectivePatterns?.join(", ") || session],
		["effectiveResolved", [entry.effectiveResolved, entry.effectiveThinkingLevel].filter(Boolean).join(" · ")],
		[
			"prewalk",
			[
				t(`agentHub.defs.prewalk.${prewalk}`),
				entry.prewalkPattern,
				entry.prewalkResolved && `→ ${entry.prewalkResolved}`,
			]
				.filter(Boolean)
				.join(" "),
		],
		["thinking", entry.thinkingLevel],
		["tools", entry.tools?.join(", ")],
		["spawns", entry.spawns === "*" ? "*" : Array.isArray(entry.spawns) ? entry.spawns.join(", ") : undefined],
		["skills", entry.autoloadSkills?.join(", ")],
		["blocking", yesNo(entry.blocking)],
		["readSummarize", yesNo(entry.readSummarize)],
		["output", output],
	];
	const rows = rawRows
		.filter((row): row is readonly [string, string] => typeof row[1] === "string" && row[1].length > 0)
		.map(([key, value]) => [t(`agentHub.defs.detail.${key}`), value] as const);
	return (
		<details className="group/details">
			<summary className="flex min-h-(--sc-control-sm) w-fit cursor-pointer list-none items-center gap-1 rounded-(--sc-radius-sm) text-sc-xs text-(--sc-text-muted) hover:text-(--sc-text) focus-visible:outline-(length:--sc-focus-width) focus-visible:outline-(--sc-focus-ring) [&::-webkit-details-marker]:hidden">
				<ChevronRight aria-hidden className="size-3 shrink-0 group-open/details:rotate-90" />
				{t("agentHub.defs.inspect")}
			</summary>
			<MetaGrid
				className="mt-2 grid grid-cols-[auto_minmax(0,1fr)] gap-x-4 gap-y-1 rounded-(--sc-radius-md) bg-(--sc-surface-sidebar) px-3 py-2 text-sc-xs"
				ddClassName="font-mono break-all text-(--sc-text-secondary)"
				rows={rows}
			/>
		</details>
	);
}

interface RowHandlers {
	toggle: (name: string, disabled: boolean) => void;
	beginEdit: (name: string) => void;
	cancelEdit: () => void;
	saveModel: (name: string, raw: string) => void;
	setPrewalk: (name: string, next: PrewalkState) => void;
	offerUpdate: (entry: DefinitionEntry) => void;
	action: (action: DefinitionAction, entry: DefinitionEntry) => void;
}

const DefinitionRow = memo(function DefinitionRow(p: {
	entry: DefinitionEntry;
	state: AgentSettingsState;
	busy: boolean;
	editing: boolean;
	handlers: RowHandlers;
}) {
	const { entry, state, busy, editing, handlers } = p;
	const t = useT();
	const remoteTab = useFocusedTabDevice() !== undefined;
	const [draft, setDraft] = useState("");
	const disabled = state.disabledAgents.includes(entry.name);
	const override = state.modelOverrides[entry.name]?.trim() || undefined;
	const prewalk = prewalkStateOf(state.prewalkOverrides, entry.name);
	const offer = templateModelOffer(entry);

	useEffect(() => {
		if (editing) setDraft(override ?? "");
	}, [editing, override]);

	const editable = Boolean(entry.scope && entry.filePath);
	const onDisk = Boolean(
		!remoteTab && entry.filePath && !entry.filePath.startsWith("embedded:") && entry.source !== "bundled",
	);
	const menuSpecs: Array<false | [DefinitionAction, string, ContextMenuItem["icon"], boolean?]> = entry.source
		? [
				editable && ["edit", t("agentStudio.row.edit"), Pencil],
				["duplicate", t(entry.scope ? "agentStudio.row.duplicate" : "agentStudio.row.customizeCopy"), Copy],
				onDisk && ["open", t("agentStudio.file.open"), ExternalLink],
				onDisk && ["reveal", t("agentStudio.file.reveal"), FolderOpen],
				editable && ["delete", t("agentStudio.row.delete"), Trash2, true],
			]
		: [];
	const menuItems: ContextMenuItem[] = menuSpecs
		.filter((s): s is [DefinitionAction, string, ContextMenuItem["icon"], boolean?] => Boolean(s))
		.map(([id, label, icon, danger]) => ({ id, label, icon, danger, onSelect: () => handlers.action(id, entry) }));

	return (
		<li className="flex flex-col gap-2.5 py-2.5 agent-definition-row">
			<div className="flex items-start gap-4">
				<div className="min-w-0 flex-1">
					<div className="flex flex-wrap items-center gap-2">
						<h3
							className={cx(
								"text-sc-md font-medium",
								disabled ? "text-(--sc-text-muted) line-through" : "text-(--sc-text)",
							)}
						>
							{entry.name}
						</h3>
						{entry.source && <Badge variant="default">{agentSourceLabel(t, entry.source)}</Badge>}
						{disabled && <Badge variant="warning">{t("agentHub.defs.disabledBadge")}</Badge>}
					</div>
					{entry.description && (
						<p className="mt-0.5 line-clamp-2 text-sc-sm text-(--sc-text-muted)">{entry.description}</p>
					)}
				</div>
				<Switch
					checked={!disabled}
					disabled={busy}
					label={t("agents.defs.enableAgent", { name: entry.name })}
					onCheckedChange={en => handlers.toggle(entry.name, !en)}
				/>
				{menuItems.length > 0 && (
					<MenuButton
						align="end"
						icon={<MoreHorizontal />}
						items={menuItems}
						label={t("agentStudio.row.menu", { name: entry.name })}
						size="sm"
						variant="ghost"
					/>
				)}
			</div>
			<div className="flex flex-wrap items-center gap-x-6 gap-y-2 text-sc-sm">
				<div className="flex min-w-0 items-center gap-2">
					<span className="shrink-0 text-(--sc-text-muted)">{t("agentHub.defs.modelLabel")}</span>
					{editing ? (
						<>
							<Input
								aria-label={t("agentHub.defs.modelLabel")}
								autoFocus
								className="w-64"
								controlSize="sm"
								disabled={busy}
								mono
								onChange={e => setDraft(e.target.value)}
								onKeyDown={e => {
									if (isImeKeyEvent(e)) return;
									if (e.key === "Enter") handlers.saveModel(entry.name, draft);
									else if (e.key === "Escape") {
										e.preventDefault();
										e.stopPropagation();
										handlers.cancelEdit();
									}
								}}
								placeholder={t("agentHub.defs.modelPlaceholder")}
								value={draft}
							/>
							<ActionButton disabled={busy} onClick={() => handlers.saveModel(entry.name, draft)}>
								{t("common.save")}
							</ActionButton>
							<ActionButton disabled={busy} onClick={handlers.cancelEdit} variant="ghost">
								{t("common.cancel")}
							</ActionButton>
						</>
					) : (
						<>
							<span
								className={cx("truncate", override ? "font-mono text-(--sc-text)" : "text-(--sc-text-subtle)")}
							>
								{override ?? t("agentHub.defs.modelSession")}
							</span>
							<ActionButton disabled={busy} onClick={() => handlers.beginEdit(entry.name)} variant="ghost">
								{t("agentHub.defs.modelEdit")}
							</ActionButton>
						</>
					)}
				</div>
				<div className="flex items-center gap-2">
					<span className="text-(--sc-text-muted)">{t("agentHub.defs.prewalkLabel")}</span>
					<Select
						aria-label={t("agentHub.defs.prewalkLabel")}
						controlSize="sm"
						disabled={busy}
						onChange={e => handlers.setPrewalk(entry.name, e.target.value as PrewalkState)}
						options={tOptions(t, "agentHub.defs.prewalk", PREWALK_STATES)}
						value={prewalk}
					/>
				</div>
			</div>
			{offer && (
				<div className="flex flex-wrap items-center gap-x-3 gap-y-1 text-sc-sm text-(--sc-text-muted)">
					<span>{t(offer.legacy ? "agentHub.defs.roleModel.hint" : "agentHub.defs.roleModel.hintEdited")}</span>
					<ActionButton disabled={busy} onClick={() => handlers.offerUpdate(entry)}>
						{t("agentHub.defs.roleModel.update")}
					</ActionButton>
				</div>
			)}
			<DefinitionDetails entry={entry} override={override} prewalk={prewalk} />
		</li>
	);
});

export function AgentDefinitions() {
	const tabRpc = useTabRpc();
	const t = useT();
	const rpc = useAgentSettings();
	const subagents = useSubagentsStore(s => s.subagents);
	const [query, setQuery] = useState("");
	const [sourceFilter, setSourceFilter] = useState<SourceFilter>("all");
	const [editingName, setEditingName] = useState<string | null>(null);
	const [editorTarget, setEditorTarget] = useState<AgentEditorTarget | null>(null);
	const [galleryOpen, setGalleryOpen] = useState(false);
	const [deleting, setDeleting] = useState<DefinitionEntry | null>(null);
	const [modelUpdate, setModelUpdate] = useState<ModelUpdateTarget | null>(null);
	const { busy: actionBusy, run } = useAction<"delete">();

	const entries = useMemo(() => {
		const state = rpc.state;
		const byName = new Map<string, DefinitionEntry>();
		if (state) {
			for (const def of state.definitions) byName.set(def.name, def);
			for (const name of [
				...state.disabledAgents,
				...Object.keys(state.modelOverrides),
				...Object.keys(state.prewalkOverrides),
			])
				if (!byName.has(name)) byName.set(name, { name });
		}
		for (const sub of subagents.values()) {
			const existing = byName.get(sub.agent);
			if (!existing) byName.set(sub.agent, { name: sub.agent, source: sub.agentSource });
			else if (!existing.source) byName.set(sub.agent, { ...existing, source: sub.agentSource });
		}
		return [...byName.values()].sort((a, b) => a.name.localeCompare(b.name));
	}, [rpc.state, subagents]);

	const sourceCounts = useMemo(() => {
		const counts: Record<SourceFilter, number> = { all: entries.length, project: 0, user: 0, bundled: 0 };
		for (const e of entries)
			if (e.source && e.source in counts) counts[e.source as RpcAgentDefinitionInfo["source"]]++;
		return counts;
	}, [entries]);

	const filtered = useMemo(() => {
		const q = query.trim().toLowerCase();
		return entries.filter(
			e =>
				(sourceFilter === "all" || e.source === sourceFilter) &&
				(!q || e.name.toLowerCase().includes(q) || e.description?.toLowerCase().includes(q)),
		);
	}, [entries, query, sourceFilter]);

	const failed = useCallback((error: unknown) => toastError({ title: t("agentHub.actionFailed"), error }), [t]);
	const readFile = useCallback(
		async (filePath: string): Promise<RpcAgentFileContent | null> => {
			const res = await tabRpc.readAgentFile(filePath);
			if (!res.success) {
				failed(res.error);
				return null;
			}
			return res.data as RpcAgentFileContent;
		},
		[tabRpc, failed],
	);

	const handlers = useMemo<RowHandlers>(() => {
		const patch = <K extends keyof AgentSettingsState>(key: K, setting: string, value: AgentSettingsState[K]) => {
			if (rpc.state) void rpc.mutate({ ...rpc.state, [key]: value }, () => tabRpc.setSetting(setting, value));
		};
		const patchMap = (key: "modelOverrides" | "prewalkOverrides", setting: string, name: string, value?: string) => {
			if (!rpc.state) return;
			const next = { ...rpc.state[key] };
			if (value) next[name] = value;
			else delete next[name];
			patch(key, setting, next);
		};
		return {
			toggle: (name, disabled) => {
				if (!rpc.state) return;
				const next = new Set(rpc.state.disabledAgents);
				if (disabled) next.add(name);
				else next.delete(name);
				patch(
					"disabledAgents",
					"task.disabledAgents",
					[...next].sort((a, b) => a.localeCompare(b)),
				);
			},
			beginEdit: setEditingName,
			cancelEdit: () => setEditingName(null),
			saveModel: (name, raw) => {
				setEditingName(null);
				patchMap("modelOverrides", "task.agentModelOverrides", name, raw.trim() || undefined);
			},
			setPrewalk: (name, v) =>
				patchMap("prewalkOverrides", "task.agentPrewalk", name, v === "default" ? undefined : v),
			offerUpdate: async entry => {
				if (!entry.filePath) return;
				const file = await readFile(entry.filePath);
				if (!file) return;
				const offer = templateModelOffer({
					name: entry.name,
					scope: file.scope,
					filePath: file.filePath,
					model: file.parsed?.fields.model,
				});
				if (!offer) return rpc.refresh();
				const edit = replaceModelLine(file.content, offer.to);
				if (!edit) return failed(t("agentHub.defs.roleModel.noLine", { name: entry.name }));
				setModelUpdate({ name: entry.name, scope: file.scope, filePath: file.filePath, offer, edit });
			},
			action: async (action, entry) => {
				const filePath = entry.filePath;
				if (action === "open" || action === "reveal")
					return filePath
						? void (await revealAgentFile(filePath, action, t("agentStudio.file.openFailed")))
						: undefined;
				if (action === "delete") return setDeleting(entry);
				if ((action === "edit" || (action === "duplicate" && entry.scope)) && filePath) {
					const file = await readFile(filePath);
					if (!file) return;
					if (action === "duplicate" && !file.parsed) return failed(file.parseError ?? t("agentHub.actionFailed"));
					const draft = file.parsed
						? draftFromFields(file.parsed.fields, file.parsed.body)
						: { ...emptyAgentDraft(), name: entry.name, instructions: splitFrontmatter(file.content).body };
					if (action === "edit")
						return setEditorTarget({
							mode: "edit",
							draft,
							scope: file.scope,
							original: file.content,
							filePath: file.filePath,
							parseError: file.parseError,
						});
					const taken = (rpc.state?.definitions ?? []).map(d => d.name);
					return setEditorTarget({
						mode: "create",
						draft: { ...draft, name: copyName(draft.name || entry.name, taken) },
						scope: file.scope,
						original: file.content,
					});
				}
				if (action !== "duplicate") return;
				const res = await tabRpc.getAgentDefinition(entry.name);
				if (!res.success) return failed(res.error);
				const { systemPrompt, ...fields } = res.data as RpcAgentDefinitionDetail;
				setEditorTarget({ mode: "create", draft: draftFromFields(fields, systemPrompt), scope: "user" });
			},
		};
	}, [rpc, tabRpc, readFile, failed, t]);

	const openNew = (draft: AgentDraft = emptyAgentDraft(), scope: AgentFileScope = "user") =>
		setEditorTarget({ mode: "create", draft, scope });

	const loadedState = rpc.state;
	const definitions = loadedState?.definitions ?? [];
	const notConnected = !rpc.ready ? t("agentHub.notConnected") : undefined;
	const noAgents = Boolean(loadedState) && entries.length === 0;
	const sourceTabs = SOURCE_FILTERS.filter(s => s === "all" || s === sourceFilter || sourceCounts[s] > 0);
	const showSources =
		sourceFilter !== "all" || sourceTabs.some(s => s !== "all" && sourceCounts[s] < sourceCounts.all);
	const authoringButtons = (primaryFirst: boolean, size?: "sm") => {
		const common = { disabled: !rpc.ready, disabledReason: notConnected, size };
		const create = (
			<Button {...common} icon={<Plus />} key="new" onClick={() => openNew()} variant="primary">
				{t("agentStudio.newAgent")}
			</Button>
		);
		const templates = (
			<Button
				{...common}
				icon={<LayoutTemplate />}
				key="tpl"
				onClick={() => setGalleryOpen(true)}
				variant="secondary"
			>
				{t("agentStudio.templates")}
			</Button>
		);
		return primaryFirst ? [create, templates] : [templates, create];
	};

	return (
		<div className="flex flex-col gap-4">
			<div className="flex flex-wrap items-center gap-3">
				<SearchField
					className="min-w-0 flex-1 basis-48"
					label={t("agentHub.defs.searchPlaceholder")}
					onValueChange={setQuery}
					placeholder={t("agentHub.defs.searchPlaceholder")}
					value={query}
				/>
				{showSources && (
					<StateTabs
						active={sourceFilter}
						ariaLabel={t("agents.defs.sourceFilter")}
						attrs={{ "data-agent-sources": true }}
						badgeFor={s => sourceCounts[s]}
						labelFor={s => t(`agentHub.source.${s}`)}
						onChange={setSourceFilter}
						values={sourceTabs}
					/>
				)}
				<div className="ml-auto flex flex-wrap items-center gap-2">
					<RefreshButton disabled={!rpc.ready} label={notConnected} loading={rpc.loading} onClick={rpc.refresh} />
					{!noAgents && authoringButtons(false)}
				</div>
			</div>

			{!loadedState ? (
				rpc.loading || (!rpc.error && rpc.ready) ? (
					<SkeletonRows className="py-4" label={t("common.loading")} widths={[52, 68, 44, 60, 50]} />
				) : (
					<ErrorEmpty
						error={rpc.error}
						icon={<Users />}
						onRetry={rpc.refresh}
						retryDisabled={!rpc.ready}
						retryDisabledReason={notConnected}
						title={t("agentHub.loadFailed")}
					/>
				)
			) : noAgents ? (
				<EmptyState
					actions={authoringButtons(true, "sm")}
					description={t("agentHub.defs.emptyHint")}
					icon={<Users />}
					title={t("agentHub.defs.empty")}
				/>
			) : filtered.length === 0 ? (
				<EmptyState
					actions={
						<ActionButton
							onClick={() => {
								setQuery("");
								setSourceFilter("all");
							}}
						>
							{t("agents.defs.clearFilters")}
						</ActionButton>
					}
					icon={<Users />}
					title={t("agentHub.defs.empty")}
				/>
			) : (
				<ul className="divide-y divide-(--sc-line) border-y border-(--sc-line)">
					{filtered.map(entry => (
						<DefinitionRow
							busy={rpc.busy || !rpc.ready}
							editing={editingName === entry.name}
							entry={entry}
							handlers={handlers}
							key={entry.name}
							state={loadedState}
						/>
					))}
				</ul>
			)}

			<AgentEditorSheet
				definitions={definitions}
				onClose={() => setEditorTarget(null)}
				onSaved={saved => {
					setEditorTarget(null);
					toast({
						variant: "success",
						title: t("agentStudio.save.saved", { name: saved.name }),
						message: saved.filePath,
					});
					rpc.refresh();
				}}
				target={editorTarget}
			/>
			<ModelUpdateDialog onClose={() => setModelUpdate(null)} onDone={rpc.refresh} target={modelUpdate} />
			<TemplateGallery
				definitions={definitions}
				onClose={() => setGalleryOpen(false)}
				onCustomize={(template, scope) => {
					setGalleryOpen(false);
					openNew(templateDraft(template), scope);
				}}
				onInstalled={rpc.refresh}
				open={galleryOpen}
			/>
			<ConfirmDialog
				busy={actionBusy === "delete"}
				confirmLabel={t("agentStudio.row.delete")}
				consequence={t("agentStudio.delete.warning")}
				onCancel={() => setDeleting(null)}
				onConfirm={() => {
					const filePath = deleting?.filePath;
					if (!deleting || !filePath) return;
					const { name } = deleting;
					void run("delete", async () => rpcOk(await tabRpc.deleteAgentFile(filePath)), {
						errorTitle: t("agentHub.actionFailed"),
						success: { title: t("agentStudio.delete.done", { name }), message: filePath },
						onFinally: () => {
							setDeleting(null);
							rpc.refresh();
						},
					});
				}}
				open={deleting !== null}
				title={t("agentStudio.delete.title", { name: deleting?.name ?? "" })}
			>
				{deleting?.filePath ?? ""}
			</ConfirmDialog>
		</div>
	);
}
