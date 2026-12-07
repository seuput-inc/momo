/**
 * Plugin detail sheet: enabled toggle, features checkboxes, and schema-driven settings form.
 * `PluginDetailBody` is the sheet content (tests mount it directly).
 */

import { Check, RefreshCw, RotateCcw } from "lucide-react";
import { type ReactNode, useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { RpcPluginDetail, RpcPluginInfo } from "../../../../shared/rpc-types";
import type { InlineFailure } from "../../../lib/error-detail";
import { cx } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { useTabRpc } from "../../../lib/tab-rpc";
import { useSessionStore } from "../../../stores/session";
import { toast, toastError } from "../../../stores/toast";
import {
	Badge,
	Banner,
	Button,
	Card,
	Checkbox,
	ErrorDetail,
	IconButton,
	InlineNotice,
	Input,
	SectionLabel,
	Sheet,
	Spinner,
	SwitchField,
	TextArea,
} from "../../common";
import { ArrayChipEditor } from "../../settings/editors/ArrayChipEditor";
import { RecordKvEditor } from "../../settings/editors/RecordKvEditor";
import { type ModelValueGroup, ModelValueSelect } from "../../settings/ModelValueSelect";
import { omitKey } from "../panel-hooks";
import { InlineConfirm, PanelRetryNotice } from "../panel-primitives";
import {
	type AssembleError,
	assembleFieldValue,
	draftForField,
	isFieldDirty,
	isFlatRecord,
	isFlatStringArray,
	parsePluginSettingsSchema,
	type SettingField,
} from "./plugin-settings";
import { mutationError, runPluginActivation } from "./rpc-result";

type ResetState = "idle" | "confirming" | "busy";

const isComplexKind = (kind: SettingField["kind"]): boolean =>
	kind === "stringArray" || kind === "record" || kind === "json";

const ASSEMBLE_ERROR_KEY: Record<AssembleError, string> = {
	number: "pluginDetail.errNumber",
	jsonArray: "pluginDetail.errJsonArray",
	jsonObject: "pluginDetail.errJsonObject",
	json: "pluginDetail.errJson",
};

function FieldError({ error, className }: { error: InlineFailure | undefined; className?: string }) {
	if (!error) return null;
	return (
		<span className={cx("mt-1 block text-sc-sm break-words text-(--sc-danger)", className)}>
			{error.message}
			<ErrorDetail className="mt-0.5" error={error.cause} />
		</span>
	);
}

function SettingFieldRow({
	field,
	value,
	draft,
	hasStoredValue,
	error,
	saving,
	replacing,
	resetState,
	onDraft,
	onReplace,
	onReset,
}: {
	field: SettingField;
	value: unknown;
	hasStoredValue: boolean;
	draft: unknown;
	error: InlineFailure | undefined;
	saving: boolean;
	replacing: boolean;
	resetState: ResetState;
	onDraft: (value: unknown) => void;
	onReplace: (active: boolean) => void;
	onReset: (action: "ask" | "confirm" | "cancel") => void;
}) {
	const t = useT();
	const hasDraft = draft !== undefined;
	const enumGroups = useMemo<readonly ModelValueGroup[]>(
		() => [{ label: "", options: (field.options ?? []).map(option => ({ value: option })) }],
		[field.options],
	);

	const resetControls = hasStoredValue ? (
		resetState === "idle" ? (
			<IconButton icon={<RotateCcw />} label={t("pluginDetail.reset")} onClick={() => onReset("ask")} size="sm" />
		) : (
			<InlineConfirm
				className="shrink-0"
				confirmLabel={t("pluginDetail.resetConfirm")}
				confirmVariant="danger"
				loading={resetState === "busy"}
				onCancel={() => onReset("cancel")}
				onConfirm={() => onReset("confirm")}
			/>
		)
	) : null;

	if (field.kind === "boolean") {
		return (
			<div className="py-2">
				<div className="flex items-start gap-1">
					<div className="min-w-0 flex-1">
						<SwitchField
							aria-label={field.key}
							badge={field.secret ? <Badge variant="warning">{t("pluginDetail.secretBadge")}</Badge> : undefined}
							checked={hasDraft ? draft === true : value === true}
							description={field.description}
							disabled={saving}
							label={field.key}
							onCheckedChange={onDraft}
						/>
					</div>
					{resetControls && <div className="mt-1.5 shrink-0">{resetControls}</div>}
				</div>
				<FieldError className="px-2" error={error} />
			</div>
		);
	}

	const strDraft = typeof draft === "string" ? draft : "";
	const textValue = typeof draft === "string" ? draft : draftForField(field, value);
	const textArea = (areaValue: string, placeholder?: string) => (
		<TextArea
			aria-label={field.key}
			autoGrow
			disabled={saving}
			mono
			onChange={event => onDraft(event.target.value)}
			placeholder={placeholder}
			rows={3}
			spellCheck={false}
			value={areaValue}
		/>
	);
	const textInput = (secret?: boolean) => (
		<Input
			aria-label={field.key}
			autoComplete={secret ? "off" : undefined}
			disabled={saving}
			mono={secret}
			onChange={event => onDraft(event.target.value)}
			placeholder={secret ? t(hasStoredValue ? "pluginDetail.maskedKeep" : "pluginDetail.maskedUnset") : undefined}
			type={secret ? "password" : field.kind === "number" ? "number" : undefined}
			value={secret ? strDraft : textValue}
		/>
	);

	let control: ReactNode;
	if (field.secret) {
		control = isComplexKind(field.kind) ? (
			replacing ? (
				<div className="mt-2">
					{textArea(strDraft, t("pluginDetail.replaceHint"))}
					<div className="mt-1 flex justify-end">
						<Button onClick={() => onReplace(false)} size="sm" type="button" variant="ghost">
							{t("common.cancel")}
						</Button>
					</div>
				</div>
			) : (
				<Card className="mt-2 flex items-center justify-between px-3 py-1.5" padding="none">
					<span className="text-sc-sm text-(--sc-text-muted)">••••••••</span>
					<Button disabled={saving} onClick={() => onReplace(true)} size="sm" type="button" variant="ghost">
						{t("pluginDetail.replace")}
					</Button>
				</Card>
			)
		) : (
			textInput(true)
		);
	} else if (field.kind === "enum" && (field.options?.length ?? 0) > 0) {
		control = (
			<ModelValueSelect
				disabled={saving}
				groups={enumGroups}
				onCommit={onDraft}
				value={typeof draft === "string" ? draft : typeof value === "string" ? value : ""}
			/>
		);
	} else if (field.kind === "stringArray") {
		const values = hasDraft && isFlatStringArray(draft) ? draft : isFlatStringArray(value) ? value : [];
		control = <ArrayChipEditor disabled={saving} onCommit={onDraft} values={values} />;
	} else if (field.kind === "record") {
		const record = hasDraft && isFlatRecord(draft) ? draft : isFlatRecord(value) ? value : {};
		control = <RecordKvEditor disabled={saving} onCommit={onDraft} value={record} />;
	} else {
		control = field.kind === "json" ? textArea(textValue) : textInput();
	}

	return (
		<div className="py-3">
			<div className="flex min-h-(--sc-control-sm) items-center gap-2">
				<span className="truncate text-sc-md font-medium text-(--sc-text)" title={field.key}>
					{field.key}
				</span>
				{field.secret && <Badge variant="warning">{t("pluginDetail.secretBadge")}</Badge>}
				{resetControls}
			</div>
			{field.description && (
				<span className="mt-0.5 block text-sc-sm text-(--sc-text-muted)">{field.description}</span>
			)}
			<div className="mt-2">{control}</div>
			<FieldError error={error} />
		</div>
	);
}

export function PluginDetailSheet({
	plugin,
	onClose,
	onChanged,
}: {
	plugin: RpcPluginInfo | null;
	onClose: () => void;
	onChanged: () => Promise<void>;
}) {
	const t = useT();
	const lastRef = useRef(plugin);
	if (plugin) lastRef.current = plugin;
	const shown = plugin ?? lastRef.current;
	return (
		<Sheet onClose={onClose} open={plugin !== null} size="lg" title={shown?.name ?? ""}>
			<div className="mb-2 text-sc-sm text-(--sc-text-muted)">
				{shown && (
					<span className="flex flex-wrap items-center gap-1.5">
						{shown.version && <span className="tabular-nums">v{shown.version}</span>}
						<Badge variant={shown.marketplace === "npm" ? "info" : "default"}>{shown.marketplace}</Badge>
						{shown.scope && <Badge variant="muted">{t(`invPanel.scope.${shown.scope}`)}</Badge>}
					</span>
				)}
			</div>
			{shown && <PluginDetailBody key={shown.id ?? shown.name} onChanged={onChanged} plugin={shown} />}
		</Sheet>
	);
}

export function PluginDetailBody({ plugin, onChanged }: { plugin: RpcPluginInfo; onChanged: () => Promise<void> }) {
	const tabRpc = useTabRpc();
	const t = useT();
	const td = (k: string, p?: Record<string, string | number>) => t(`pluginDetail.${k}`, p);
	const detailError = (title: string, detail?: unknown) => (
		<InlineNotice className="mt-2" copyLabel={td("copyError")} detail={detail} live title={title} tone="danger" />
	);
	const sidecarReady = useSessionStore(state => state.status) === "ready";
	const pluginId = plugin.id ?? plugin.name;
	const [detail, setDetail] = useState<RpcPluginDetail | null>(null);
	const [loading, setLoading] = useState(true);
	const [loadError, setLoadError] = useState<string | null>(null);
	const [enabledBusy, setEnabledBusy] = useState(false);
	const [featuresDraft, setFeaturesDraft] = useState<string[] | null>(null);
	const [featuresBusy, setFeaturesBusy] = useState(false);
	const [featuresError, setFeaturesError] = useState<InlineFailure | null>(null);
	const [drafts, setDrafts] = useState<Readonly<Record<string, unknown>>>({});
	const [fieldErrors, setFieldErrors] = useState<Readonly<Record<string, InlineFailure>>>({});
	const [saving, setSaving] = useState(false);
	const [savedTick, setSavedTick] = useState(false);
	const [replacingKey, setReplacingKey] = useState<string | null>(null);
	const [resetKey, setResetKey] = useState<string | null>(null);
	const [resetBusy, setResetBusy] = useState(false);
	const savedTimer = useRef<number | undefined>(undefined);

	useEffect(() => () => window.clearTimeout(savedTimer.current), []);

	const load = useCallback(async () => {
		setLoadError(null);
		if (!sidecarReady) {
			setDetail(null);
			setLoadError(t("common.notConnected"));
			setLoading(false);
			return;
		}
		try {
			const res = await tabRpc.getPluginDetail(pluginId);
			if (res.success) setDetail(res.data as RpcPluginDetail);
			else setLoadError(res.error);
		} catch (cause) {
			setLoadError(String(cause));
		} finally {
			setLoading(false);
		}
	}, [pluginId, sidecarReady, t, tabRpc.getPluginDetail]);

	useEffect(() => {
		void load();
	}, [load]);

	const fields = useMemo(
		() => (detail ? parsePluginSettingsSchema(detail.settingsSchema, detail.values, detail.configuredKeys) : []),
		[detail],
	);

	const toggleEnabled = (next: boolean) => {
		if (!sidecarReady) return;
		void runPluginActivation({
			pluginId,
			expected: next ? "enabled" : "disabled",
			run: () => tabRpc.setPluginEnabled(pluginId, next, plugin.scope),
			onNoOrigin: () => toast({ variant: "warning", message: t("pluginActivation.routePending") }),
			onStart: () => setEnabledBusy(true),
			onError: error => toastError({ title: t("invPanel.pluginToggleFailed"), error }),
			onSuccess: async () => {
				await load();
				await onChanged();
			},
			onFinally: () => setEnabledBusy(false),
		});
	};

	const enabledFeatures = useMemo(() => detail?.features.filter(f => f.enabled).map(f => f.id) ?? [], [detail]);
	const currentFeatures = featuresDraft ?? enabledFeatures;
	const featuresDirty =
		featuresDraft !== null && [...featuresDraft].sort().join("\0") !== [...enabledFeatures].sort().join("\0");

	const saveFeatures = () => {
		if (!sidecarReady || featuresDraft === null || featuresBusy) return;
		void runPluginActivation({
			pluginId,
			expected: "enabled",
			unknownError: t("pluginDetail.unknownError"),
			run: () => tabRpc.setPluginFeatures(pluginId, featuresDraft),
			onNoOrigin: () => setFeaturesError({ message: t("pluginActivation.routePending") }),
			onStart: () => {
				setFeaturesBusy(true);
				setFeaturesError(null);
			},
			onError: cause => setFeaturesError({ message: t("pluginDetail.featuresSaveFailed"), cause }),
			onSuccess: async () => {
				setFeaturesDraft(null);
				await load();
			},
			onFinally: () => setFeaturesBusy(false),
		});
	};

	const setDraft = (key: string, value: unknown) => {
		setDrafts(prev => ({ ...prev, [key]: value }));
		setFieldErrors(prev => omitKey(prev, key));
	};

	const dirtyKeys = useMemo(() => {
		if (!detail) return [];
		return fields
			.filter(field => {
				if (!(field.key in drafts)) return false;
				const draft = drafts[field.key];
				if (field.secret) {
					return isComplexKind(field.kind)
						? replacingKey === field.key && typeof draft === "string" && draft.trim() !== ""
						: typeof draft === "string" && draft !== "";
				}
				return isFieldDirty(field, draft, detail.values[field.key] ?? field.default);
			})
			.map(field => field.key);
	}, [detail, fields, drafts, replacingKey]);

	const saveSettings = async () => {
		if (!sidecarReady || !detail || saving || dirtyKeys.length === 0) return;
		setSaving(true);
		const failures: Record<string, InlineFailure> = {};
		const succeeded: string[] = [];
		for (const field of fields) {
			if (!dirtyKeys.includes(field.key)) continue;
			const assembled = assembleFieldValue(field, drafts[field.key]);
			if (!assembled.ok) {
				failures[field.key] = {
					message: t(ASSEMBLE_ERROR_KEY[assembled.error]),
					...(assembled.error === "json" ? { cause: assembled.detail } : {}),
				};
				continue;
			}
			try {
				const failure = mutationError(
					await tabRpc.setPluginSetting(pluginId, field.key, assembled.value),
					t("pluginDetail.unknownError"),
				);
				if (failure !== null)
					failures[field.key] = { message: t("pluginDetail.settingSaveFailed"), cause: failure };
				else succeeded.push(field.key);
			} catch (cause) {
				failures[field.key] = { message: t("pluginDetail.settingSaveFailed"), cause };
			}
		}
		if (succeeded.length > 0) {
			setDrafts(prev => succeeded.reduce(omitKey, prev));
			if (replacingKey !== null && succeeded.includes(replacingKey)) setReplacingKey(null);
		}
		setFieldErrors(failures);
		setSaving(false);
		if (succeeded.length > 0 && Object.keys(failures).length === 0) {
			setSavedTick(true);
			window.clearTimeout(savedTimer.current);
			savedTimer.current = window.setTimeout(() => setSavedTick(false), 2000);
		}
		await load();
	};

	const resetField = async (field: SettingField) => {
		if (!sidecarReady) return;
		setResetBusy(true);
		try {
			const failure = mutationError(
				await tabRpc.deletePluginSetting(pluginId, field.key),
				t("pluginDetail.unknownError"),
			);
			if (failure !== null) {
				setFieldErrors(prev => ({
					...prev,
					[field.key]: { message: t("pluginDetail.resetFailed"), cause: failure },
				}));
				return;
			}
			setDrafts(prev => omitKey(prev, field.key));
			if (replacingKey === field.key) setReplacingKey(null);
			await load();
		} catch (cause) {
			setFieldErrors(prev => ({ ...prev, [field.key]: { message: t("pluginDetail.resetFailed"), cause } }));
		} finally {
			setResetBusy(false);
			setResetKey(null);
		}
	};

	const failedCount = Object.keys(fieldErrors).length;
	const retryLoad = () => {
		setLoading(true);
		void load();
	};

	if (detail === null && loading) {
		return (
			<div className="flex items-center justify-center py-10">
				<Spinner label={t("common.loading")} />
			</div>
		);
	}
	if (detail === null && loadError !== null) {
		return (
			<PanelRetryNotice
				className="w-full"
				copyLabel={t("pluginDetail.copyError")}
				detail={loadError}
				onRetry={retryLoad}
				retryDisabled={!sidecarReady}
				retryDisabledReason={!sidecarReady ? t("common.notConnected") : undefined}
				title={t("pluginDetail.loadFailed")}
			/>
		);
	}
	if (detail === null) return null;

	return (
		<div className="flex flex-col gap-6">
			{loadError !== null && (
				<Banner
					actions={
						<Button
							disabled={!sidecarReady}
							disabledReason={!sidecarReady ? t("common.notConnected") : undefined}
							icon={<RefreshCw />}
							onClick={retryLoad}
							size="sm"
						>
							{t("common.retry")}
						</Button>
					}
					title={t("pluginDetail.stale")}
					variant="danger"
				>
					<ErrorDetail error={loadError} />
				</Banner>
			)}
			<fieldset className="contents" disabled={!sidecarReady}>
				<section>
					<SwitchField
						checked={detail.enabled}
						description={t("pluginDetail.enabledHint")}
						disabled={enabledBusy}
						label={t("pluginDetail.enabled")}
						onCheckedChange={toggleEnabled}
					/>
				</section>
				<section>
					<SectionLabel className="mb-1">{t("pluginDetail.features")}</SectionLabel>
					{detail.features.length === 0 ? (
						<p className="py-2 text-sc-sm text-(--sc-text-muted)">{t("pluginDetail.featuresEmpty")}</p>
					) : (
						<>
							<div className="divide-y divide-(--sc-line) border-y border-(--sc-line)">
								{detail.features.map(feature => (
									<label
										className="flex cursor-pointer items-start gap-2.5 py-2.5"
										data-check-label
										key={feature.id}
									>
										<Checkbox
											checked={currentFeatures.includes(feature.id)}
											className="mt-1"
											disabled={featuresBusy}
											onChange={event => {
												setFeaturesError(null);
												setFeaturesDraft(prev => {
													const base = prev ?? enabledFeatures;
													return event.target.checked
														? [...base, feature.id]
														: base.filter(item => item !== feature.id);
												});
											}}
										/>
										<span className="min-w-0 flex-1">
											<span className="block text-sc-md font-medium text-(--sc-text)">{feature.id}</span>
											{feature.description && (
												<span className="mt-0.5 block text-sc-sm text-(--sc-text-muted)">
													{feature.description}
												</span>
											)}
										</span>
									</label>
								))}
							</div>
							{featuresError && detailError(featuresError.message, featuresError.cause)}
							<div className="mt-2 flex justify-end">
								<Button
									disabled={!sidecarReady || !featuresDirty || featuresBusy}
									loading={featuresBusy}
									onClick={saveFeatures}
									size="sm"
								>
									{t("pluginDetail.saveFeatures")}
								</Button>
							</div>
						</>
					)}
				</section>
				<section>
					<SectionLabel className="mb-1">{t("pluginDetail.settings")}</SectionLabel>
					{fields.length === 0 ? (
						<p className="py-2 text-sc-sm text-(--sc-text-muted)">{t("pluginDetail.settingsEmpty")}</p>
					) : (
						<>
							<div className="divide-y divide-(--sc-line) border-y border-(--sc-line)">
								{fields.map(field => (
									<SettingFieldRow
										draft={drafts[field.key]}
										error={fieldErrors[field.key]}
										field={field}
										hasStoredValue={detail.configuredKeys.includes(field.key)}
										key={field.key}
										onDraft={value => setDraft(field.key, value)}
										onReplace={active => {
											setReplacingKey(active ? field.key : null);
											if (active) setDraft(field.key, "");
											else setDrafts(prev => omitKey(prev, field.key));
										}}
										onReset={action =>
											action === "ask"
												? setResetKey(field.key)
												: action === "cancel"
													? setResetKey(null)
													: void resetField(field)
										}
										replacing={replacingKey === field.key}
										resetState={resetKey === field.key ? (resetBusy ? "busy" : "confirming") : "idle"}
										saving={saving}
										value={field.secret ? undefined : (detail.values[field.key] ?? field.default)}
									/>
								))}
							</div>
							{failedCount > 0 && detailError(td("someFailed", { count: failedCount }))}
							<div className="mt-2 flex items-center justify-end gap-2">
								{savedTick && (
									<span className="flex items-center gap-1 text-sc-sm text-(--sc-success)" role="status">
										<Check className="size-(--sc-icon-sm)" />
										{t("pluginDetail.saved")}
									</span>
								)}
								<Button
									disabled={!sidecarReady || dirtyKeys.length === 0 || saving}
									loading={saving}
									onClick={() => void saveSettings()}
									size="sm"
									variant="primary"
								>
									{t("pluginDetail.saveSettings")}
								</Button>
							</div>
						</>
					)}
				</section>
			</fieldset>
		</div>
	);
}
