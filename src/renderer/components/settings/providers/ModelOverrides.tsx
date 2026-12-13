import { Pencil, Plus, RotateCcw } from "lucide-react";
import { useState } from "react";
import type {
	CustomModelEffort,
	CustomModelThinkingMode,
	CustomProviderApi,
	CustomProviderOptions,
	ModelOverrideInput,
} from "../../../../shared/ipc-types";
import { uiLocale } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { useModelStore } from "../../../stores/model";
import { useFocusedTabDevice } from "../../../stores/remote";
import { toast, toastError } from "../../../stores/toast";
import { Button, Checkbox, ConfirmDialog, IconButton, Input, ListRow, Select } from "../../common";
import { SettingsSection } from "../SettingsLayout";
import { FormModal, type Translate, useAsyncAction, useConfirm } from "../shared";
import type { ProviderCatalog } from "./ProviderList";
import { refreshCatalogOrWarn } from "./provider-helpers";

type Tri = "" | "on" | "off";
const TRI: Record<string, Tri> = { "": "", on: "on", off: "off" };
const EFFORT_ORDER: readonly CustomModelEffort[] = ["minimal", "low", "medium", "high", "xhigh", "max"];

type Target = { provider: string; modelId: string };
interface Draft extends Target {
	name: string;
	contextWindow: string;
	maxTokens: string;
	api: CustomProviderApi | "";
	reasoning: Tri;
	replay: Tri;
	thinkingMode: CustomModelThinkingMode | "";
	efforts: CustomModelEffort[];
	effortMap: Partial<Record<CustomModelEffort, string>>;
}

const triOf = (value: boolean | undefined): Tri => (value === undefined ? "" : value ? "on" : "off");
const boolOf = (value: Tri): boolean | undefined => (value === "" ? undefined : value === "on");

const draftOf = (target: Target, override: ModelOverrideInput | undefined): Draft => ({
	...target,
	name: override?.name ?? "",
	contextWindow: override?.contextWindow?.toString() ?? "",
	maxTokens: override?.maxTokens?.toString() ?? "",
	api: override?.api ?? "",
	reasoning: triOf(override?.reasoning),
	replay: triOf(override?.replayReasoning),
	thinkingMode: override?.thinking?.mode ?? "",
	efforts: override?.thinking?.efforts ?? [],
	effortMap: override?.thinking?.effortMap ?? {},
});

function tokenCount(text: string): number | undefined | null {
	const trimmed = text.trim();
	if (!trimmed) return undefined;
	const value = Number(trimmed);
	return Number.isInteger(value) && value > 0 ? value : null;
}

export function overrideFromDraft(draft: Draft): { override: ModelOverrideInput } | { problem: string } {
	const contextWindow = tokenCount(draft.contextWindow);
	const maxTokens = tokenCount(draft.maxTokens);
	if (contextWindow === null || maxTokens === null) return { problem: "modelOverrides.problem.number" };
	if (draft.thinkingMode && draft.efforts.length === 0) return { problem: "modelOverrides.problem.levels" };
	const reasoning = boolOf(draft.reasoning);
	const replayReasoning = boolOf(draft.replay);
	const effortMap: Partial<Record<CustomModelEffort, string>> = {};
	if (draft.thinkingMode) {
		for (const effort of draft.efforts) {
			const wire = draft.effortMap[effort]?.trim();
			if (wire) effortMap[effort] = wire;
		}
	}
	return {
		override: {
			...(draft.name.trim() ? { name: draft.name.trim() } : {}),
			...(contextWindow !== undefined ? { contextWindow } : {}),
			...(maxTokens !== undefined ? { maxTokens } : {}),
			...(draft.api ? { api: draft.api } : {}),
			...(reasoning !== undefined ? { reasoning } : {}),
			...(replayReasoning !== undefined ? { replayReasoning } : {}),
			...(draft.thinkingMode
				? {
						thinking: {
							mode: draft.thinkingMode,
							efforts: draft.efforts,
							...(Object.keys(effortMap).length > 0 ? { effortMap } : {}),
						},
					}
				: {}),
		},
	};
}

function summary(override: ModelOverrideInput, t: Translate): string {
	return (
		[
			override.name,
			override.contextWindow &&
				t("modelOverrides.summary.context", { count: override.contextWindow.toLocaleString(uiLocale()) }),
			override.maxTokens &&
				t("modelOverrides.summary.output", { count: override.maxTokens.toLocaleString(uiLocale()) }),
			override.reasoning !== undefined &&
				t(override.reasoning ? "modelOverrides.summary.reasoningOn" : "modelOverrides.summary.reasoningOff"),
			override.thinking && t("modelOverrides.summary.levels", { levels: override.thinking.efforts.join(", ") }),
			override.api,
			override.replayReasoning !== undefined &&
				t(override.replayReasoning ? "modelOverrides.summary.replayOn" : "modelOverrides.summary.replayOff"),
		]
			.filter(Boolean)
			.join(" · ") || t("modelOverrides.summary.none")
	);
}

export function ModelOverrides({ catalog, accountId }: { catalog: ProviderCatalog; accountId?: string }) {
	const t = useT();
	const device = useFocusedTabDevice();
	const refreshProviders = useModelStore(state => state.refreshProviders);
	const [editing, setEditing] = useState<Draft | null>(null);
	const resetConfirm = useConfirm<Target>();
	const { busy, run } = useAsyncAction();
	const rows = catalog.customConfigs.flatMap(config =>
		Object.entries(config.modelOverrides ?? {}).map(([modelId, override]) => ({
			provider: config.id,
			modelId,
			override,
		})),
	);

	const write = async (target: Target, override: ModelOverrideInput | null): Promise<boolean> => {
		let ok = false;
		await run(async () => {
			try {
				await window.omp.models.setModelOverride(target.provider, target.modelId, override, device, accountId);
				await refreshCatalogOrWarn(refreshProviders, t);
				await catalog.load();
				toast({
					variant: "success",
					message: t(override ? "modelOverrides.saved" : "modelOverrides.reset", {
						model: `${target.provider}/${target.modelId}`,
					}),
				});
				ok = true;
			} catch (cause) {
				toastError({ title: t("modelOverrides.saveFailed"), error: cause });
			}
		});
		return ok;
	};

	return (
		<SettingsSection
			actions={
				<Button
					data-model-override-add
					disabled={!catalog.options}
					icon={<Plus />}
					onClick={() => setEditing(draftOf({ provider: "", modelId: "" }, undefined))}
					size="sm"
					variant="secondary"
				>
					{t("modelOverrides.add")}
				</Button>
			}
			id="settings-models-overrides"
			title={t("modelOverrides.title")}
		>
			{rows.length === 0 ? (
				<p className="py-2 text-sc-sm text-(--sc-text-muted)">{t("modelOverrides.empty")}</p>
			) : (
				<ul>
					{rows.map(row => {
						const modelKey = `${row.provider}/${row.modelId}`;
						return (
							<li key={modelKey}>
								<ListRow
									actions={
										<>
											<IconButton
												icon={<Pencil />}
												label={t("modelOverrides.edit", { model: modelKey })}
												onClick={() => setEditing(draftOf(row, row.override))}
												size="sm"
											/>
											<IconButton
												icon={<RotateCcw />}
												label={t("modelOverrides.resetLabel", { model: modelKey })}
												onClick={() => resetConfirm.ask(row)}
												size="sm"
											/>
										</>
									}
									onClick={() => setEditing(draftOf(row, row.override))}
									rowProps={{ "data-model-override": modelKey }}
									secondary={summary(row.override, t)}
									title={<span className="font-mono">{modelKey}</span>}
									titleText={modelKey}
								/>
							</li>
						);
					})}
				</ul>
			)}
			{editing && catalog.options && (
				<OverrideEditor
					busy={busy}
					draft={editing}
					isNew={!rows.some(row => row.provider === editing.provider && row.modelId === editing.modelId)}
					onCancel={() => setEditing(null)}
					onSave={async (target, override) => {
						if (await write(target, override)) setEditing(null);
					}}
					options={catalog.options}
				/>
			)}
			<ConfirmDialog
				busy={busy}
				confirmLabel={t("modelOverrides.resetConfirm")}
				consequence={t("modelOverrides.resetBody", {
					model: resetConfirm.target ? `${resetConfirm.target.provider}/${resetConfirm.target.modelId}` : "",
				})}
				onCancel={resetConfirm.cancel}
				onConfirm={() => {
					const target = resetConfirm.target;
					if (target) void write(target, null).then(() => resetConfirm.cancel());
				}}
				open={resetConfirm.target !== null}
				title={t("modelOverrides.resetTitle")}
			/>
		</SettingsSection>
	);
}

function OverrideEditor({
	draft: initial,
	isNew,
	options,
	busy,
	onCancel,
	onSave,
}: {
	draft: Draft;
	isNew: boolean;
	options: CustomProviderOptions;
	busy: boolean;
	onCancel: () => void;
	onSave: (target: Target, override: ModelOverrideInput) => Promise<void>;
}) {
	const t = useT();
	const models = useModelStore(state => state.availableModels);
	const [draft, setDraft] = useState(initial);
	const [problem, setProblem] = useState<string | null>(null);
	const patch = (next: Partial<Draft>) => setDraft(current => ({ ...current, ...next }));
	const key = draft.provider ? `${draft.provider}/${draft.modelId}` : "";
	const current = models.find(model => model.provider === draft.provider && model.id === draft.modelId);
	const efforts = EFFORT_ORDER.filter(effort => options.efforts.includes(effort));
	const inherit = { value: "", label: t("modelOverrides.inherit") };
	const triOptions = [
		inherit,
		{ value: "on", label: t("modelOverrides.on") },
		{ value: "off", label: t("modelOverrides.off") },
	];

	const save = () => {
		if (!draft.provider || !draft.modelId) {
			setProblem("modelOverrides.problem.model");
			return;
		}
		const result = overrideFromDraft(draft);
		if ("problem" in result) {
			setProblem(result.problem);
			return;
		}
		setProblem(null);
		void onSave({ provider: draft.provider, modelId: draft.modelId }, result.override);
	};

	return (
		<FormModal
			onClose={onCancel}
			onSubmit={save}
			open
			saving={busy}
			size="md"
			submitLabel={t("common.save")}
			submitTestAttrs={{ "data-model-override-save": "" }}
			title={isNew ? t("modelOverrides.add") : t("modelOverrides.editTitle", { model: key })}
		>
			<div className="flex flex-col gap-3" data-model-override-editor>
				{isNew && (
					<Select
						data-model-override-model
						label={t("modelOverrides.model")}
						onChange={event => {
							const value = event.target.value;
							const slash = value.indexOf("/");
							patch(
								slash < 0
									? { provider: "", modelId: "" }
									: { provider: value.slice(0, slash), modelId: value.slice(slash + 1) },
							);
						}}
						options={[
							{ value: "", label: t("modelOverrides.pickModel") },
							...models.map(model => {
								const id = `${model.provider}/${model.id}`;
								return { value: id, label: id };
							}),
						]}
						value={key}
					/>
				)}
				<Input
					label={t("modelOverrides.name")}
					onChange={event => patch({ name: event.target.value })}
					placeholder={current?.name ?? draft.modelId}
					value={draft.name}
				/>
				<div className="grid grid-cols-2 gap-3">
					<Input
						data-model-override-context
						inputMode="numeric"
						label={t("modelOverrides.contextWindow")}
						onChange={event => patch({ contextWindow: event.target.value })}
						placeholder={current?.contextWindow ? String(current.contextWindow) : inherit.label}
						value={draft.contextWindow}
					/>
					<Input
						inputMode="numeric"
						label={t("modelOverrides.maxTokens")}
						onChange={event => patch({ maxTokens: event.target.value })}
						placeholder={current?.maxTokens ? String(current.maxTokens) : inherit.label}
						value={draft.maxTokens}
					/>
				</div>
				<div className="grid grid-cols-2 gap-3">
					<Select
						label={t("modelOverrides.api")}
						onChange={event => patch({ api: event.target.value as Draft["api"] })}
						options={[inherit, ...options.apis.map(api => ({ value: api, label: api }))]}
						value={draft.api}
					/>
					<Select
						label={t("modelOverrides.reasoning")}
						onChange={event => patch({ reasoning: TRI[event.target.value] ?? "" })}
						options={triOptions}
						value={draft.reasoning}
					/>
				</div>
				<Select
					hint={t("modelOverrides.replayHint")}
					label={t("modelOverrides.replay")}
					onChange={event => patch({ replay: TRI[event.target.value] ?? "" })}
					options={triOptions}
					value={draft.replay}
				/>
				<Select
					data-model-override-mode
					hint={t("modelOverrides.levelsHint")}
					label={t("modelOverrides.levels")}
					onChange={event => patch({ thinkingMode: event.target.value as Draft["thinkingMode"] })}
					options={[inherit, ...options.thinkingModes.map(mode => ({ value: mode, label: mode }))]}
					value={draft.thinkingMode}
				/>
				{draft.thinkingMode && (
					<fieldset className="flex flex-col gap-1.5" data-model-override-levels>
						<legend className="sr-only">{t("modelOverrides.levels")}</legend>
						{efforts.map(effort => {
							const checked = draft.efforts.includes(effort);
							return (
								<div className="flex items-center gap-3" key={effort}>
									<label
										className="inline-flex w-28 items-center gap-2 text-sc-sm text-(--sc-text)"
										data-check-label
									>
										<Checkbox
											checked={checked}
											data-model-override-effort={effort}
											onChange={() =>
												patch({
													efforts: efforts.filter(candidate =>
														candidate === effort ? !checked : draft.efforts.includes(candidate),
													),
												})
											}
										/>
										{effort}
									</label>
									{checked && (
										<div className="min-w-0 flex-1">
											<Input
												aria-label={t("modelOverrides.wireValue", { level: effort })}
												controlSize="sm"
												mono
												onChange={event =>
													patch({ effortMap: { ...draft.effortMap, [effort]: event.target.value } })
												}
												placeholder={effort}
												value={draft.effortMap[effort] ?? ""}
											/>
										</div>
									)}
								</div>
							);
						})}
					</fieldset>
				)}
				{problem && (
					<p className="text-sc-sm text-(--sc-danger)" role="alert">
						{t(problem)}
					</p>
				)}
			</div>
		</FormModal>
	);
}
