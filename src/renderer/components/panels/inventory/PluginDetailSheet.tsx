import { useTabRpc } from "../../../lib/tab-rpc";
/**
 * Plugin detail sheet: the selected plugin's configuration, opened from a
 * row in Settings › Plugins & resources (right-edge Sheet, size lg).
 *
 * - Enabled switch: same set_plugin_enabled RPC the list-row switch uses.
 * - Features: checkbox list staged locally, saved via set_plugin_features.
 * - Settings: schema-driven single form (not stepped) reusing the Settings
 *   editors — ModelValueSelect for enums, ArrayChipEditor for string
 *   arrays, RecordKvEditor for flat records, boolean row switches, and a
 *   validated JSON textarea for complex/unknown shapes. Field-level
 *   validation errors from the server (set_plugin_setting `{ok:false,
 *   error}`) render under their field and KEEP the user's input.
 * - Masked keys (/key|token|secret|password/i) are write-only: the stored
 *   value is never echoed into an input — empty input means "keep".
 *
 * Every mutation refetches get_plugin_detail afterward — reload may change
 * derived values, so no optimistic derivation of the saved state.
 * `PluginDetailBody` is the sheet content (tests mount it directly).
 */

import { Check, RefreshCw, RotateCcw, X } from "lucide-react";
import { type ReactNode, useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { RpcPluginDetail, RpcPluginInfo } from "../../../../shared/rpc-types";
import type { InlineFailure } from "../../../lib/error-detail";
import { useT } from "../../../lib/i18n";
import {
	capturePluginActivationOrigin,
	handlePluginActivation,
	isPluginActivationOriginActive,
} from "../../../lib/plugin-activation";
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
import { mutationError } from "./rpc-result";

type ResetState = "idle" | "confirming" | "busy";

// ============================================================================
// Settings field row
// ============================================================================

function SettingFieldRow({
	field,
	value,
	draft,
	hasDraft,
	hasStoredValue,
	error,
	saving,
	replacing,
	resetState,
	onDraft,
	onReplace,
	onCancelReplace,
	onResetAsk,
	onResetConfirm,
	onResetCancel,
}: {
	field: SettingField;
	/** Effective value shown by the editor (declared default when unset). */
	value: unknown;
	/** Whether the plugin has an explicit persisted override for this key. */
	hasStoredValue: boolean;
	/** Staged draft (unknown kind per editor). */
	draft: unknown;
	hasDraft: boolean;
	/** Server validation or client assembly failure, rendered under the field. */
	error: InlineFailure | undefined;
	saving: boolean;
	/** Masked complex field is in "replace" mode (empty JSON textarea). */
	replacing: boolean;
	resetState: ResetState;
	onDraft: (value: unknown) => void;
	onReplace: () => void;
	onCancelReplace: () => void;
	onResetAsk: () => void;
	onResetConfirm: () => void;
	onResetCancel: () => void;
}) {
	const t = useT();
	const hasValue = hasStoredValue;
	const enumGroups = useMemo<readonly ModelValueGroup[]>(
		() => [{ label: "", options: (field.options ?? []).map(option => ({ value: option })) }],
		[field.options],
	);

	const resetControls = hasValue ? (
		resetState === "idle" ? (
			<IconButton icon={<RotateCcw />} label={t("pluginDetail.reset")} onClick={onResetAsk} size="sm" />
		) : (
			<span className="flex shrink-0 items-center gap-0.5">
				<IconButton
					icon={<Check />}
					label={t("pluginDetail.resetConfirm")}
					loading={resetState === "busy"}
					onClick={onResetConfirm}
					size="sm"
					variant="danger"
				/>
				<IconButton
					disabled={resetState === "busy"}
					icon={<X />}
					label={t("common.cancel")}
					onClick={onResetCancel}
					size="sm"
				/>
			</span>
		)
	) : null;

	const header = (
		<div className="flex min-h-(--sc-control-sm) items-center gap-2">
			<span className="truncate text-sc-md font-medium text-(--sc-text)" title={field.key}>
				{field.key}
			</span>
			{field.secret && <Badge variant="warning">{t("pluginDetail.secretBadge")}</Badge>}
			{resetControls}
		</div>
	);

	// Boolean: full-row switch, staged into the form like every other kind.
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
							onCheckedChange={next => onDraft(next)}
						/>
					</div>
					{resetControls && <div className="mt-1.5 shrink-0">{resetControls}</div>}
				</div>
				{error && (
					<span className="mt-1 block px-2 text-sc-sm break-words text-(--sc-danger)">
						{error.message}
						<ErrorDetail className="mt-0.5" error={error.cause} />
					</span>
				)}
			</div>
		);
	}

	let control: ReactNode;
	if (field.secret) {
		// Write-only: never echo the stored value; empty input means "keep".
		if (field.kind === "stringArray" || field.kind === "record" || field.kind === "json") {
			control = replacing ? (
				<div className="mt-2">
					<TextArea
						aria-label={field.key}
						autoGrow
						disabled={saving}
						mono
						onChange={event => onDraft(event.target.value)}
						placeholder={t("pluginDetail.replaceHint")}
						rows={3}
						spellCheck={false}
						value={typeof draft === "string" ? draft : ""}
					/>
					<div className="mt-1 flex justify-end">
						<Button onClick={onCancelReplace} size="sm" type="button" variant="ghost">
							{t("common.cancel")}
						</Button>
					</div>
				</div>
			) : (
				<Card className="mt-2 flex items-center justify-between px-3 py-1.5" padding="none">
					<span className="text-sc-sm text-(--sc-text-muted)">••••••••</span>
					<Button disabled={saving} onClick={onReplace} size="sm" type="button" variant="ghost">
						{t("pluginDetail.replace")}
					</Button>
				</Card>
			);
		} else {
			control = (
				<Input
					aria-label={field.key}
					autoComplete="off"
					disabled={saving}
					mono
					onChange={event => onDraft(event.target.value)}
					placeholder={hasValue ? t("pluginDetail.maskedKeep") : t("pluginDetail.maskedUnset")}
					type="password"
					value={typeof draft === "string" ? draft : ""}
				/>
			);
		}
	} else if (field.kind === "enum") {
		control =
			field.options !== undefined && field.options.length > 0 ? (
				<ModelValueSelect
					disabled={saving}
					groups={enumGroups}
					onCommit={next => onDraft(next)}
					value={typeof draft === "string" ? draft : typeof value === "string" ? value : ""}
				/>
			) : (
				<Input
					aria-label={field.key}
					disabled={saving}
					onChange={event => onDraft(event.target.value)}
					value={typeof draft === "string" ? draft : draftForField(field, value)}
				/>
			);
	} else if (field.kind === "number") {
		control = (
			<Input
				aria-label={field.key}
				disabled={saving}
				onChange={event => onDraft(event.target.value)}
				type="number"
				value={typeof draft === "string" ? draft : draftForField(field, value)}
			/>
		);
	} else if (field.kind === "string") {
		control = (
			<Input
				aria-label={field.key}
				disabled={saving}
				onChange={event => onDraft(event.target.value)}
				value={typeof draft === "string" ? draft : draftForField(field, value)}
			/>
		);
	} else if (field.kind === "stringArray") {
		const values = hasDraft && isFlatStringArray(draft) ? draft : isFlatStringArray(value) ? value : [];
		control = <ArrayChipEditor disabled={saving} onCommit={next => onDraft(next)} values={values} />;
	} else if (field.kind === "record") {
		const record = hasDraft && isFlatRecord(draft) ? draft : isFlatRecord(value) ? value : {};
		control = <RecordKvEditor disabled={saving} onCommit={next => onDraft(next)} value={record} />;
	} else {
		control = (
			<TextArea
				aria-label={field.key}
				autoGrow
				disabled={saving}
				mono
				onChange={event => onDraft(event.target.value)}
				rows={3}
				spellCheck={false}
				value={typeof draft === "string" ? draft : draftForField(field, value)}
			/>
		);
	}

	return (
		<div className="py-3">
			{header}
			{field.description && (
				<span className="mt-0.5 block text-sc-sm text-(--sc-text-muted)">{field.description}</span>
			)}
			<div className="mt-2">{control}</div>
			{error && (
				<span className="mt-1 block text-sc-sm break-words text-(--sc-danger)">
					{error.message}
					<ErrorDetail className="mt-0.5" error={error.cause} />
				</span>
			)}
		</div>
	);
}

// ============================================================================
// Sheet
// ============================================================================

/** Badges under the sheet title: version, source, scope. */
function PluginMeta({ plugin }: { plugin: RpcPluginInfo }) {
	const t = useT();
	return (
		<span className="flex flex-wrap items-center gap-1.5">
			{plugin.version && <span className="tabular-nums">v{plugin.version}</span>}
			{plugin.marketplace === "npm" ? (
				<Badge variant="info">npm</Badge>
			) : (
				<Badge variant="default">{plugin.marketplace}</Badge>
			)}
			{plugin.scope && <Badge variant="muted">{t(`invPanel.scope.${plugin.scope}`)}</Badge>}
		</span>
	);
}

/**
 * Right-edge Sheet hosting one plugin's detail. `plugin === null` closes it;
 * the last plugin stays rendered through the exit animation.
 */
export function PluginDetailSheet({
	plugin,
	onClose,
	onChanged,
}: {
	plugin: RpcPluginInfo | null;
	onClose: () => void;
	/** Reload the plugins list (enabled state is visible there). */
	onChanged: () => Promise<void>;
}) {
	const lastRef = useRef(plugin);
	if (plugin) lastRef.current = plugin;
	const shown = plugin ?? lastRef.current;
	return (
		<Sheet onClose={onClose} open={plugin !== null} size="lg" title={shown?.name ?? ""}>
			<div className="mb-2 text-sc-sm text-(--sc-text-muted)">
				{shown ? <PluginMeta plugin={shown} /> : undefined}
			</div>
			{shown && <PluginDetailBody key={shown.id ?? shown.name} onChanged={onChanged} plugin={shown} />}
		</Sheet>
	);
}

export function PluginDetailBody({
	plugin,
	onChanged,
}: {
	/** The list row that was clicked (id/name/scope fallback for the RPCs). */
	plugin: RpcPluginInfo;
	/** Reload the plugins list (enabled state is visible there). */
	onChanged: () => Promise<void>;
}) {
	const tabRpc = useTabRpc();
	const t = useT();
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

	useEffect(
		() => () => {
			window.clearTimeout(savedTimer.current);
		},
		[],
	);

	const load = useCallback(async (): Promise<void> => {
		setLoadError(null);
		if (!sidecarReady) {
			setDetail(null);
			setLoadError(t("common.notConnected"));
			setLoading(false);
			return;
		}
		try {
			const res = await tabRpc.getPluginDetail(pluginId);
			if (res.success) {
				setDetail(res.data as RpcPluginDetail);
			} else {
				setLoadError(res.error);
			}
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

	// ---- enabled (set_plugin_enabled — same RPC as the list-row toggle) ----
	const toggleEnabled = async (next: boolean): Promise<void> => {
		if (!sidecarReady) return;
		const origin = capturePluginActivationOrigin();
		if (!origin) {
			toast({ variant: "warning", message: t("pluginActivation.routePending") });
			return;
		}
		setEnabledBusy(true);
		try {
			const res = await tabRpc.setPluginEnabled(pluginId, next, plugin.scope);
			if (!res.success) {
				if (isPluginActivationOriginActive(origin)) {
					toastError({ title: t("invPanel.pluginToggleFailed"), error: res });
				}
				return;
			}
			const data = res.data as { activation?: string } | undefined;
			await handlePluginActivation(data?.activation, { pluginId, expected: next ? "enabled" : "disabled" }, origin);
			if (!isPluginActivationOriginActive(origin)) return;
			await load();
			await onChanged();
		} catch (cause) {
			if (isPluginActivationOriginActive(origin)) {
				toastError({ title: t("invPanel.pluginToggleFailed"), error: cause });
			}
		} finally {
			setEnabledBusy(false);
		}
	};

	// ---- features ----
	const enabledFeatures = useMemo(() => detail?.features.filter(f => f.enabled).map(f => f.id) ?? [], [detail]);
	const currentFeatures = featuresDraft ?? enabledFeatures;
	const featuresDirty =
		featuresDraft !== null && [...featuresDraft].sort().join("\0") !== [...enabledFeatures].sort().join("\0");

	const toggleFeature = (id: string, on: boolean): void => {
		setFeaturesError(null);
		setFeaturesDraft(prev => {
			const base = prev ?? enabledFeatures;
			return on ? [...base, id] : base.filter(item => item !== id);
		});
	};

	const saveFeatures = async (): Promise<void> => {
		if (!sidecarReady) return;
		const origin = capturePluginActivationOrigin();
		if (!origin) {
			setFeaturesError({ message: t("pluginActivation.routePending") });
			return;
		}
		if (featuresDraft === null || featuresBusy) return;
		setFeaturesBusy(true);
		setFeaturesError(null);
		try {
			const res = await tabRpc.setPluginFeatures(pluginId, featuresDraft);
			const failure = mutationError(res, t("pluginDetail.unknownError"));
			if (failure !== null) {
				if (isPluginActivationOriginActive(origin)) {
					setFeaturesError({ message: t("pluginDetail.featuresSaveFailed"), cause: failure });
				}
				return;
			}
			const data = res.data as { activation?: string } | undefined;
			await handlePluginActivation(data?.activation, { pluginId, expected: "enabled" }, origin);
			if (!isPluginActivationOriginActive(origin)) return;
			setFeaturesDraft(null);
			await load();
		} catch (cause) {
			if (isPluginActivationOriginActive(origin)) {
				setFeaturesError({ message: t("pluginDetail.featuresSaveFailed"), cause });
			}
		} finally {
			setFeaturesBusy(false);
		}
	};

	// ---- settings ----
	const setDraft = (key: string, value: unknown): void => {
		setDrafts(prev => ({ ...prev, [key]: value }));
		setFieldErrors(prev => {
			if (!(key in prev)) return prev;
			const rest = { ...prev };
			delete rest[key];
			return rest;
		});
	};

	const clearDraft = (key: string): void => {
		setDrafts(prev => {
			if (!(key in prev)) return prev;
			const rest = { ...prev };
			delete rest[key];
			return rest;
		});
	};

	/** Keys Save will write: non-secret fields whose draft diverges; secret fields with a non-empty draft. */
	const dirtyKeys = useMemo(() => {
		if (!detail) return [];
		return fields
			.filter(field => {
				if (!(field.key in drafts)) return false;
				const draft = drafts[field.key];
				if (field.secret) {
					// Write-only — empty means keep; complex kinds write only from replace mode.
					if (field.kind === "stringArray" || field.kind === "record" || field.kind === "json") {
						return replacingKey === field.key && typeof draft === "string" && draft.trim() !== "";
					}
					return typeof draft === "string" && draft !== "";
				}
				return isFieldDirty(field, draft, detail.values[field.key] ?? field.default);
			})
			.map(field => field.key);
	}, [detail, fields, drafts, replacingKey]);

	const assembleFailure = (error: AssembleError, detailMessage?: string): InlineFailure => {
		switch (error) {
			case "number":
				return { message: t("pluginDetail.errNumber") };
			case "jsonArray":
				return { message: t("pluginDetail.errJsonArray") };
			case "jsonObject":
				return { message: t("pluginDetail.errJsonObject") };
			case "json":
				return { message: t("pluginDetail.errJson"), cause: detailMessage };
		}
	};

	const saveSettings = async (): Promise<void> => {
		if (!sidecarReady || !detail || saving || dirtyKeys.length === 0) return;
		setSaving(true);
		const failures: Record<string, InlineFailure> = {};
		const succeeded: string[] = [];
		for (const field of fields) {
			if (!dirtyKeys.includes(field.key)) continue;
			const assembled = assembleFieldValue(field, drafts[field.key]);
			if (!assembled.ok) {
				// Client-side assembly failure — keep the draft, flag the field.
				failures[field.key] = assembleFailure(assembled.error, assembled.detail);
				continue;
			}
			try {
				const res = await tabRpc.setPluginSetting(pluginId, field.key, assembled.value);
				const failure = mutationError(res, t("pluginDetail.unknownError"));
				if (failure !== null) {
					// Server-side validation — keep the user's input in place.
					failures[field.key] = { message: t("pluginDetail.settingSaveFailed"), cause: failure };
				} else {
					succeeded.push(field.key);
				}
			} catch (cause) {
				failures[field.key] = { message: t("pluginDetail.settingSaveFailed"), cause };
			}
		}
		if (succeeded.length > 0) {
			setDrafts(prev => {
				const next = { ...prev };
				for (const key of succeeded) delete next[key];
				return next;
			});
			if (replacingKey !== null && succeeded.includes(replacingKey)) setReplacingKey(null);
		}
		setFieldErrors(failures);
		setSaving(false);
		if (succeeded.length > 0 && Object.keys(failures).length === 0) {
			setSavedTick(true);
			window.clearTimeout(savedTimer.current);
			savedTimer.current = window.setTimeout(() => setSavedTick(false), 2000);
		}
		// Reload may change derived values — the refetch is the source of truth.
		await load();
	};

	const resetField = async (field: SettingField): Promise<void> => {
		if (!sidecarReady) return;
		setResetBusy(true);
		try {
			const res = await tabRpc.deletePluginSetting(pluginId, field.key);
			const failure = mutationError(res, t("pluginDetail.unknownError"));
			if (failure !== null) {
				setFieldErrors(prev => ({
					...prev,
					[field.key]: { message: t("pluginDetail.resetFailed"), cause: failure },
				}));
				return;
			}
			clearDraft(field.key);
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

	const retry = (
		<Button
			disabled={!sidecarReady}
			icon={<RefreshCw />}
			onClick={() => {
				setLoading(true);
				void load();
			}}
			size="sm"
			disabledReason={!sidecarReady ? t("common.notConnected") : undefined}
		>
			{t("common.retry")}
		</Button>
	);

	if (detail === null && loading) {
		return (
			<div className="flex items-center justify-center py-10">
				<Spinner label={t("common.loading")} />
			</div>
		);
	}
	if (detail === null && loadError !== null) {
		return (
			<div className="flex flex-col items-start gap-3">
				<InlineNotice
					className="w-full"
					copyLabel={t("pluginDetail.copyError")}
					detail={loadError}
					live
					title={t("pluginDetail.loadFailed")}
					tone="danger"
				/>
				{retry}
			</div>
		);
	}
	if (detail === null) return null;

	return (
		<div className="flex flex-col gap-6">
			{/* A failed refresh keeps the last good detail on screen — say so, and
			    offer the re-read, instead of letting the panel look healthy. */}
			{loadError !== null && (
				<Banner actions={retry} title={t("pluginDetail.stale")} variant="danger">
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
						onCheckedChange={next => void toggleEnabled(next)}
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
										data-check-label
										className="flex cursor-pointer items-start gap-2.5 py-2.5"
										key={feature.id}
									>
										<Checkbox
											checked={currentFeatures.includes(feature.id)}
											className="mt-1"
											disabled={featuresBusy}
											onChange={event => toggleFeature(feature.id, event.target.checked)}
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
							{featuresError && (
								<InlineNotice
									className="mt-2"
									copyLabel={t("pluginDetail.copyError")}
									detail={featuresError.cause}
									live
									title={featuresError.message}
									tone="danger"
								/>
							)}
							<div className="mt-2 flex justify-end">
								<Button
									disabled={!sidecarReady || !featuresDirty || featuresBusy}
									loading={featuresBusy}
									onClick={() => void saveFeatures()}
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
										hasDraft={field.key in drafts}
										hasStoredValue={detail.configuredKeys.includes(field.key)}
										key={field.key}
										onCancelReplace={() => {
											setReplacingKey(null);
											clearDraft(field.key);
										}}
										onDraft={value => setDraft(field.key, value)}
										onReplace={() => {
											setReplacingKey(field.key);
											setDraft(field.key, "");
										}}
										onResetAsk={() => setResetKey(field.key)}
										onResetCancel={() => setResetKey(null)}
										onResetConfirm={() => void resetField(field)}
										replacing={replacingKey === field.key}
										resetState={resetKey === field.key ? (resetBusy ? "busy" : "confirming") : "idle"}
										saving={saving}
										value={
											// Unset non-secret settings show their declared default. Secret
											// values never cross the RPC boundary and are always write-only.
											field.secret ? undefined : (detail.values[field.key] ?? field.default)
										}
									/>
								))}
							</div>
							{failedCount > 0 && (
								<InlineNotice
									className="mt-2"
									copyLabel={t("pluginDetail.copyError")}
									live
									title={t("pluginDetail.someFailed", { count: failedCount })}
									tone="danger"
								/>
							)}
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
