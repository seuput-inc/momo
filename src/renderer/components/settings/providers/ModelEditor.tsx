import { ChevronDown, ChevronRight, Trash2 } from "lucide-react";
import { useRef, useState } from "react";
import type { CustomProviderModelInput, CustomProviderOptions } from "../../../../shared/ipc-types";
import { useT } from "../../../lib/i18n";
import { Card, IconButton, Input, Select } from "../../common";
import { CheckRow } from "../shared";
import { type HeaderEntry, HeaderRowsEditor } from "./provider-helpers";

const COST_FIELDS = ["input", "output", "cacheRead", "cacheWrite"] as const;
type CostField = (typeof COST_FIELDS)[number];
const THINKING_MODE_LABELS: Record<string, string> = {
	effort: "providerCfg.form.thinkingModeEffort",
	budget: "providerCfg.form.thinkingModeBudget",
	"google-level": "providerCfg.form.thinkingModeGoogle",
	"anthropic-adaptive": "providerCfg.form.thinkingModeAnthropicAdaptive",
	"anthropic-budget-effort": "providerCfg.form.thinkingModeAnthropicBudgetEffort",
};
const CAPABILITY_FLAGS = [
	{ key: "reasoning", label: "providerCfg.form.reasoning" },
	{ key: "supportsTools", label: "providerCfg.form.supportsTools" },
	{ key: "omitMaxOutputTokens", label: "providerCfg.form.omitMaxTokens" },
] as const;
const INPUT_MODALITIES = [
	{ id: "text", label: "providerCfg.form.inputText" },
	{ id: "image", label: "providerCfg.form.inputImage" },
] as const;
const LIMIT_FIELDS = [
	{ key: "contextWindow", label: "providerCfg.form.contextWindow", placeholder: "128000" },
	{ key: "maxTokens", label: "providerCfg.form.maxTokens", placeholder: "8192" },
] as const;
const GROUP_HEADING = "block text-sc-md font-medium uppercase tracking-wide text-(--sc-text-muted)";

export interface ModelRow extends Omit<CustomProviderModelInput, "id"> {
	key: number;
	id: string;
}

export function ModelEditor({
	model,
	readonly,
	disabled,
	onUpdate,
	onRemove,
	canRemove,
	options,
}: {
	model: ModelRow;
	readonly: boolean;
	disabled: boolean;
	onUpdate: (key: number, patch: Partial<Omit<ModelRow, "key">>) => void;
	onRemove: (key: number) => void;
	canRemove: boolean;
	options: CustomProviderOptions;
}) {
	const t = useT();
	const [expanded, setExpanded] = useState(false);
	const locked = readonly || disabled;
	const named = model.id.trim() || model.name?.trim() || "";
	const nextHeaderKey = useRef(1);
	const [costDrafts, setCostDrafts] = useState<Record<CostField, string>>(() => ({
		input: model.cost?.input?.toString() ?? "",
		output: model.cost?.output?.toString() ?? "",
		cacheRead: model.cost?.cacheRead?.toString() ?? "",
		cacheWrite: model.cost?.cacheWrite?.toString() ?? "",
	}));
	const [headerRows, setHeaderRows] = useState<HeaderEntry[]>(() =>
		Object.entries(model.headers ?? {}).map(([name, value]) => ({
			key: nextHeaderKey.current++,
			name,
			value,
		})),
	);
	const patch = (next: Partial<Omit<ModelRow, "key">>) => onUpdate(model.key, next);

	const commitHeaders = (rows: HeaderEntry[]) => {
		setHeaderRows(rows);
		const cleaned = rows.filter(row => row.name.trim().length > 0);
		patch({ headers: cleaned.length > 0 ? Object.fromEntries(cleaned.map(r => [r.name, r.value])) : undefined });
	};

	const updateCost = (field: CostField, value: string) => {
		const num = Number.parseFloat(value);
		const cost = {
			...model.cost,
			[field]: value.trim() !== "" && Number.isFinite(num) && num >= 0 ? num : undefined,
		};
		patch({ cost: COST_FIELDS.every(f => cost[f] === undefined) ? undefined : cost });
	};

	const updateThinkingEfforts = (effort: string, checked: boolean) => {
		if (!model.thinking) return;
		const efforts = checked
			? [...model.thinking.efforts, effort as NonNullable<ModelRow["thinking"]>["efforts"][number]]
			: model.thinking.efforts.filter(e => e !== effort);
		patch({ thinking: efforts.length === 0 ? undefined : { ...model.thinking, efforts } });
	};

	const toggleInput = (modality: "text" | "image") => {
		const current = model.input ?? [];
		const next = current.includes(modality) ? current.filter(m => m !== modality) : [...current, modality];
		patch({ input: next.length > 0 ? next : undefined });
	};

	return (
		<Card padding="none">
			<div className="flex items-center gap-2 px-3 py-2">
				<div className="flex-1">
					<Input
						aria-label={t("providerCfg.form.modelId")}
						controlSize="sm"
						disabled={locked}
						mono
						onChange={e => patch({ id: e.target.value })}
						placeholder={t("providerCfg.form.modelIdPlaceholder")}
						value={model.id}
					/>
				</div>
				<div className="flex-1">
					<Input
						aria-label={t("providerCfg.form.modelName")}
						controlSize="sm"
						disabled={locked}
						onChange={e => patch({ name: e.target.value || undefined })}
						placeholder={t("providerCfg.form.modelNamePlaceholder")}
						value={model.name ?? ""}
					/>
				</div>
				<IconButton
					aria-expanded={expanded}
					disabled={disabled}
					icon={expanded ? <ChevronDown /> : <ChevronRight />}
					label={
						named ? t("providerCfg.form.modelDetailsFor", { model: named }) : t("providerCfg.form.modelDetails")
					}
					onClick={() => setExpanded(!expanded)}
					size="sm"
				/>
				{canRemove && (
					<IconButton
						disabled={locked}
						icon={<Trash2 />}
						label={
							named ? t("providerCfg.form.modelRemoveFor", { model: named }) : t("providerCfg.form.modelRemove")
						}
						onClick={() => onRemove(model.key)}
						size="sm"
					/>
				)}
			</div>

			{expanded && (
				<div className="space-y-4 border-t border-(--sc-line) px-3 py-3">
					<div className="grid grid-cols-2 gap-3">
						<Select
							controlSize="sm"
							disabled={locked}
							hint={t("providerCfg.form.modelApiHint")}
							label={t("providerCfg.form.modelApi")}
							onChange={e => patch({ api: (e.target.value || undefined) as CustomProviderModelInput["api"] })}
							options={[
								{ value: "", label: t("providerCfg.form.modelApiInherit") },
								...options.apis.map(protocol => ({
									value: protocol,
									label: t(`providerCfg.protocol.${protocol}`),
								})),
							]}
							value={model.api ?? ""}
						/>
						<Input
							controlSize="sm"
							disabled={locked}
							hint={t("providerCfg.form.modelBaseUrlHint")}
							label={t("providerCfg.form.modelBaseUrl")}
							mono
							onChange={e => patch({ baseUrl: e.target.value || undefined })}
							placeholder={t("providerCfg.form.modelBaseUrlPlaceholder")}
							value={model.baseUrl ?? ""}
						/>
					</div>

					<div className="grid grid-cols-2 gap-3">
						{LIMIT_FIELDS.map(({ key, label, placeholder }) => (
							<Input
								controlSize="sm"
								disabled={locked}
								key={key}
								label={t(label)}
								min="0"
								onChange={e =>
									patch({ [key]: e.target.value ? Number.parseInt(e.target.value, 10) : undefined })
								}
								placeholder={placeholder}
								type="number"
								value={model[key] ?? ""}
							/>
						))}
					</div>

					<div className="flex flex-wrap items-center gap-4">
						{CAPABILITY_FLAGS.map(({ key, label }) => (
							<CheckRow
								checked={model[key] === true}
								disabled={locked}
								key={key}
								label={t(label)}
								onChange={e => patch({ [key]: e.target.checked || undefined })}
							/>
						))}
					</div>

					<div className="space-y-2">
						<span className={GROUP_HEADING}>{t("providerCfg.form.inputModalities")}</span>
						<div className="flex gap-3">
							{INPUT_MODALITIES.map(({ id, label }) => (
								<CheckRow
									checked={model.input?.includes(id) ?? false}
									disabled={locked}
									key={id}
									label={t(label)}
									onChange={() => toggleInput(id)}
								/>
							))}
						</div>
					</div>

					<div className="space-y-2">
						<span className={GROUP_HEADING}>{t("providerCfg.form.thinkingConfig")}</span>
						<CheckRow
							checked={!!model.thinking}
							disabled={locked}
							label={t("providerCfg.form.thinkingEnabled")}
							onChange={e =>
								patch({ thinking: e.target.checked ? { mode: "effort", efforts: ["medium"] } : undefined })
							}
						/>
						{model.thinking && (
							<div className="ml-6 space-y-3">
								<Select
									controlSize="sm"
									disabled={locked}
									label={t("providerCfg.form.thinkingMode")}
									onChange={e =>
										patch({
											thinking: {
												...model.thinking!,
												mode: e.target.value as NonNullable<ModelRow["thinking"]>["mode"],
											},
										})
									}
									options={options.thinkingModes.map(mode => ({
										value: mode,
										label: t(THINKING_MODE_LABELS[mode] ?? mode),
									}))}
									value={model.thinking.mode}
								/>
								<div className="space-y-1.5">
									<span className="block text-sc-sm font-medium text-(--sc-text-secondary)">
										{t("providerCfg.form.thinkingEfforts")}
									</span>
									<div className="flex flex-wrap gap-3">
										{options.efforts.map(effort => (
											<CheckRow
												checked={model.thinking!.efforts.some(value => value === effort)}
												disabled={locked}
												key={effort}
												label={effort}
												labelClassName="text-sc-xs text-(--sc-text)"
												onChange={e => updateThinkingEfforts(effort, e.target.checked)}
											/>
										))}
									</div>
								</div>
								<CheckRow
									checked={model.thinking.supportsDisplay === true}
									disabled={locked}
									label={t("providerCfg.form.thinkingDisplay")}
									onChange={e =>
										patch({
											thinking: { ...model.thinking!, supportsDisplay: e.target.checked || undefined },
										})
									}
								/>
							</div>
						)}
					</div>

					<div className="space-y-2">
						<span className={GROUP_HEADING}>{t("providerCfg.form.costTitle")}</span>
						<span className="block text-sc-xs text-(--sc-text-muted)">{t("providerCfg.form.costHint")}</span>
						<div className="grid grid-cols-2 gap-2">
							{COST_FIELDS.map(field => (
								<Input
									controlSize="sm"
									disabled={locked}
									key={field}
									label={t(`providerCfg.form.cost.${field}`)}
									min="0"
									onChange={e => {
										setCostDrafts(current => ({ ...current, [field]: e.target.value }));
										updateCost(field, e.target.value);
									}}
									placeholder="0.00"
									step="any"
									type="number"
									value={costDrafts[field]}
								/>
							))}
						</div>
					</div>

					<div className="space-y-2">
						<span className={GROUP_HEADING}>{t("providerCfg.form.modelHeaders")}</span>
						<HeaderRowsEditor
							addDisabled={disabled}
							controlSize="sm"
							locked={locked}
							onAdd={() => commitHeaders([...headerRows, { key: nextHeaderKey.current++, name: "", value: "" }])}
							onRemove={key => commitHeaders(headerRows.filter(row => row.key !== key))}
							onUpdate={(key, p) => commitHeaders(headerRows.map(r => (r.key === key ? { ...r, ...p } : r)))}
							readonly={readonly}
							rows={headerRows}
						/>
					</div>

					<Input
						controlSize="sm"
						disabled={locked}
						hint={t("providerCfg.form.premiumMultiplierHint")}
						label={t("providerCfg.form.premiumMultiplier")}
						min="0"
						onChange={e =>
							patch({ premiumMultiplier: e.target.value ? Number.parseFloat(e.target.value) : undefined })
						}
						placeholder="1.0"
						step="0.1"
						type="number"
						value={model.premiumMultiplier ?? ""}
					/>
				</div>
			)}
		</Card>
	);
}
