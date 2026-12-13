import { ChevronDown, ChevronRight, Plus } from "lucide-react";
import { useRef, useState } from "react";
import type {
	CustomProviderApi,
	CustomProviderDiscoveryType,
	CustomProviderInput,
	CustomProviderOptions,
	CustomProviderView,
} from "../../../../shared/ipc-types";
import { type InlineFailure, inlineFailure } from "../../../lib/error-detail";
import { useT } from "../../../lib/i18n";
import { useModelStore } from "../../../stores/model";
import { useFocusedTabDevice } from "../../../stores/remote";
import { Banner, Button, ErrorDetail, FieldLabel, Input, Select, TextArea } from "../../common";
import { CheckRow, SecretInput, useAsyncAction } from "../shared";
import { ModelEditor, type ModelRow } from "./ModelEditor";
import { type HeaderEntry, HeaderRowsEditor, refreshCatalogOrWarn } from "./provider-helpers";

export const defaultProviderDiscovery = (): undefined => undefined;
export const providerRequiresManualModels = (discoveryType: CustomProviderDiscoveryType | undefined): boolean =>
	discoveryType === undefined;

const ID_PATTERN = /^[a-z0-9][a-z0-9_-]{0,63}$/;
const dropKey = (errors: Record<string, string>, key: string) => {
	if (!(key in errors)) return errors;
	const { [key]: _, ...rest } = errors;
	return rest;
};
const isValidHttpUrl = (value: string) => {
	try {
		const { protocol } = new URL(value);
		return protocol === "http:" || protocol === "https:";
	} catch {
		return false;
	}
};

export interface CustomProviderFormProps {
	accountId?: string;
	editing: CustomProviderView | null;
	existing: readonly CustomProviderView[];
	options: CustomProviderOptions;
	onSaved: (providerId: string) => void;
	onCancel: () => void;
}

export function CustomProviderForm({
	accountId,
	editing,
	existing,
	options,
	onSaved,
	onCancel,
}: CustomProviderFormProps) {
	const t = useT();
	const device = useFocusedTabDevice();
	const refreshProviders = useModelStore(state => state.refreshProviders);
	const nextKey = useRef(1);
	const readonly = editing?.builtin ?? false;

	const [id, setId] = useState(editing?.id ?? "");
	const [api, setApi] = useState<CustomProviderApi>(
		(editing?.api ??
			(options.apis.includes("openai-completions") ? "openai-completions" : options.apis[0])) as CustomProviderApi,
	);
	const [baseUrl, setBaseUrl] = useState(editing?.baseUrl ?? "");
	const [apiKey, setApiKey] = useState("");
	const [clearKey, setClearKey] = useState(false);
	const [auth, setAuth] = useState<"apiKey" | "none" | "oauth" | undefined>(editing?.auth);
	const [authHeader, setAuthHeader] = useState(editing?.authHeader ?? false);
	const [discoveryType, setDiscoveryType] = useState<CustomProviderDiscoveryType | undefined>(() =>
		editing ? editing.discovery?.type : defaultProviderDiscovery(),
	);
	const [discoveryTimeout, setDiscoveryTimeout] = useState<number | undefined>(editing?.discovery?.timeoutMs);
	const [disableStrictTools, setDisableStrictTools] = useState(editing?.disableStrictTools ?? false);
	const [transport, setTransport] = useState<"pi-native" | undefined>(editing?.transport);
	const [extraBody, setExtraBody] = useState(() =>
		editing?.extraBody ? JSON.stringify(editing.extraBody, null, 2) : "",
	);
	const [models, setModels] = useState<ModelRow[]>(() =>
		editing?.models.length
			? editing.models.map(model => ({ key: nextKey.current++, ...model }))
			: [{ key: nextKey.current++, id: "", name: "" }],
	);
	const [headers, setHeaders] = useState<HeaderEntry[]>(() =>
		Object.entries(editing?.headers ?? {}).map(([name, value]) => ({
			key: nextKey.current++,
			name,
			value: String(value),
		})),
	);
	const [advancedOpen, setAdvancedOpen] = useState(
		() =>
			Object.keys(editing?.headers ?? {}).length > 0 ||
			editing?.auth !== undefined ||
			editing?.authHeader === true ||
			editing?.discovery !== undefined ||
			editing?.disableStrictTools === true ||
			editing?.transport !== undefined ||
			editing?.extraBody !== undefined,
	);
	const [errors, setErrors] = useState<Record<string, string>>({});
	const [submitError, setSubmitError] = useState<InlineFailure | null>(null);
	const { busy: submitting, run: runSubmit } = useAsyncAction();
	const locked = readonly || submitting;
	const clearErr = (key: string) => setErrors(prev => dropKey(prev, key));

	const updateModel = (key: number, patch: Partial<Omit<ModelRow, "key">>) => {
		setModels(prev => prev.map(row => (row.key === key ? { ...row, ...patch } : row)));
		clearErr("models");
	};
	const updateHeader = (key: number, patch: Partial<Omit<HeaderEntry, "key">>) => {
		setHeaders(prev => prev.map(row => (row.key === key ? { ...row, ...patch } : row)));
		clearErr("headers");
	};

	const validate = (): Record<string, string> => {
		const errs: Record<string, string> = {};
		if (!editing) {
			const candidate = id.trim();
			if (!candidate) errs.id = t("providerCfg.form.idRequired");
			else if (!ID_PATTERN.test(candidate)) errs.id = t("providerCfg.form.idSlug");
			else if (existing.some(provider => provider.id === candidate)) errs.id = t("providerCfg.form.idExists");
		}
		const url = baseUrl.trim();
		if (!url) errs.baseUrl = t("providerCfg.form.baseUrlRequired");
		else if (!isValidHttpUrl(url)) errs.baseUrl = t("providerCfg.form.baseUrlInvalid");

		const filled = models.filter(row => row.id.trim().length > 0);
		if (filled.length === 0 && providerRequiresManualModels(discoveryType)) {
			errs.models = t("providerCfg.form.modelsRequired");
		} else if (models.some(row => row.id.trim().length === 0 && (row.name?.trim().length ?? 0) > 0)) {
			errs.models = t("providerCfg.form.modelIdRequired");
		} else {
			const seen = new Set<string>();
			for (const row of filled) {
				const modelId = row.id.trim();
				if (seen.has(modelId)) {
					errs.models = t("providerCfg.form.modelDuplicate", { id: modelId });
					break;
				}
				seen.add(modelId);
			}
		}

		for (const row of filled) {
			if (!row.cost) continue;
			const fields = [row.cost.input, row.cost.output, row.cost.cacheRead, row.cost.cacheWrite];
			if (fields.some(v => v !== undefined) && !fields.every(v => v !== undefined && Number.isFinite(v) && v >= 0)) {
				errs.models = t("providerCfg.form.costAllRequired");
				break;
			}
		}

		const headerSeen = new Set<string>();
		for (const row of headers) {
			const name = row.name.trim();
			if (!name) continue;
			if (headerSeen.has(name)) {
				errs.headers = t("providerCfg.form.headerDuplicate", { name });
				setAdvancedOpen(true);
				break;
			}
			headerSeen.add(name);
		}
		return errs;
	};

	const handleSubmit = async () => {
		const errs = validate();
		setErrors(errs);
		if (Object.keys(errs).length > 0) return;

		let parsedExtraBody: Record<string, unknown> | undefined;
		if (extraBody.trim().length > 0) {
			try {
				parsedExtraBody = JSON.parse(extraBody);
			} catch {
				setErrors({ extraBody: t("providerCfg.form.extraBodyInvalid") });
				setAdvancedOpen(true);
				return;
			}
		}

		const headerEntries = headers.filter(row => row.name.trim().length > 0);
		const input: CustomProviderInput = {
			id: editing ? editing.id : id.trim(),
			api,
			baseUrl: baseUrl.trim(),
			...(apiKey.trim() ? { apiKey: apiKey.trim() } : {}),
			...(clearKey ? { clearApiKey: true } : {}),
			...(auth ? { auth } : {}),
			...(authHeader ? { authHeader: true } : {}),
			...(headerEntries.length > 0
				? { headers: Object.fromEntries(headerEntries.map(row => [row.name.trim(), row.value])) }
				: {}),
			...(discoveryType
				? { discovery: { type: discoveryType, ...(discoveryTimeout ? { timeoutMs: discoveryTimeout } : {}) } }
				: {}),
			...(disableStrictTools ? { disableStrictTools: true } : {}),
			...(transport ? { transport } : {}),
			...(parsedExtraBody ? { extraBody: parsedExtraBody } : {}),
			models: models
				.filter(row => row.id.trim().length > 0)
				.map(({ key: _, ...modelInput }) => ({
					...modelInput,
					id: modelInput.id.trim(),
					...(modelInput.name?.trim() ? { name: modelInput.name.trim() } : {}),
				})),
		};

		setSubmitError(null);
		await runSubmit(async () => {
			try {
				await window.omp.models.upsertProvider(input, device, accountId);
				await refreshCatalogOrWarn(refreshProviders, t, input.id);
				onSaved(input.id);
			} catch (cause) {
				setSubmitError(inlineFailure(cause, t("providerCfg.toast.saveFailed")));
			}
		});
	};

	const heading = editing ? t("providerCfg.title.edit", { id: editing.id }) : t("providerCfg.title.add");
	return (
		<form
			aria-label={heading}
			className="flex flex-col gap-4"
			noValidate
			onSubmit={event => {
				event.preventDefault();
				void handleSubmit();
			}}
		>
			<div>
				<h3 className="text-sc-xl font-semibold text-(--sc-text)">{heading}</h3>
				<p className="mt-1 text-sc-sm text-(--sc-text-muted)">{t("providerCfg.subtitle")}</p>
			</div>

			{readonly && <Banner variant="info">{t("providerCfg.form.builtinReadonly")}</Banner>}

			<div className="grid gap-4 sm:grid-cols-2">
				<Input
					autoFocus={!editing}
					disabled={editing !== null || submitting}
					error={errors.id}
					hint={editing ? undefined : t("providerCfg.form.idHint")}
					label={t("providerCfg.form.id")}
					mono
					onChange={event => {
						setId(event.target.value);
						clearErr("id");
					}}
					placeholder={t("providerCfg.form.idPlaceholder")}
					value={id}
				/>
				<Select
					disabled={locked}
					hint={t("providerCfg.form.apiHint")}
					label={t("providerCfg.form.api")}
					onChange={event => setApi(event.target.value as CustomProviderApi)}
					options={options.apis.map(protocol => ({
						value: protocol,
						label: t(`providerCfg.protocol.${protocol}`),
					}))}
					value={api}
				/>
			</div>

			<Input
				disabled={locked}
				error={errors.baseUrl}
				label={t("providerCfg.form.baseUrl")}
				mono
				onChange={event => {
					setBaseUrl(event.target.value);
					clearErr("baseUrl");
				}}
				placeholder={t("providerCfg.form.baseUrlPlaceholder")}
				value={baseUrl}
			/>

			<div>
				<SecretInput
					disabled={locked || clearKey}
					hideLabel={t("providerCfg.form.apiKeyHide")}
					hint={t(
						clearKey
							? "providerCfg.form.apiKeyRemovingHint"
							: editing?.hasApiKey
								? "providerCfg.form.apiKeyKeep"
								: "providerCfg.form.apiKeyOptional",
					)}
					label={t("providerCfg.form.apiKey")}
					mono
					onChange={event => {
						setApiKey(event.target.value);
						setClearKey(false);
					}}
					placeholder={
						clearKey
							? t("providerCfg.form.apiKeyRemoving")
							: (editing?.apiKeyPreview ?? t("providerCfg.form.apiKeyPlaceholder"))
					}
					showLabel={t("providerCfg.form.apiKeyShow")}
					value={apiKey}
				/>
				{editing?.hasApiKey && !readonly && (
					<Button
						className="mt-1"
						disabled={submitting}
						onClick={() => setClearKey(prev => !prev)}
						size="sm"
						variant="ghost"
					>
						{t(clearKey ? "providerCfg.form.apiKeyKeepIt" : "providerCfg.form.apiKeyRemove")}
					</Button>
				)}
			</div>

			<div>
				<FieldLabel as="span" className="mb-1.5">
					{t("providerCfg.form.models")}
				</FieldLabel>
				<div className="flex flex-col gap-2">
					{models.map(row => (
						<ModelEditor
							canRemove={models.length > 1}
							disabled={submitting}
							key={row.key}
							model={row}
							onRemove={key => setModels(prev => (prev.length > 1 ? prev.filter(r => r.key !== key) : prev))}
							onUpdate={updateModel}
							options={options}
							readonly={readonly}
						/>
					))}
				</div>
				{!readonly && (
					<Button
						className="mt-2"
						disabled={submitting}
						icon={<Plus />}
						onClick={() => setModels(prev => [...prev, { key: nextKey.current++, id: "", name: "" }])}
						size="sm"
						variant="ghost"
					>
						{t("providerCfg.form.modelAdd")}
					</Button>
				)}
				{errors.models && <span className="mt-1.5 block text-sc-sm text-(--sc-danger)">{errors.models}</span>}
				{discoveryType && (
					<span className="mt-1.5 block text-sc-sm text-(--sc-text-muted)">
						{t("providerCfg.form.modelsDiscoveryOptional")}
					</span>
				)}
			</div>

			<div className="border-t border-(--sc-line) pt-3">
				<Button
					aria-expanded={advancedOpen}
					icon={advancedOpen ? <ChevronDown /> : <ChevronRight />}
					onClick={() => setAdvancedOpen(prev => !prev)}
					size="sm"
					variant="ghost"
				>
					{t("providerCfg.form.advanced")}
				</Button>
				{advancedOpen && (
					<div className="mt-3 flex flex-col gap-4">
						<Select
							disabled={locked}
							hint={t("providerCfg.form.authHint")}
							label={t("providerCfg.form.auth")}
							onChange={event =>
								setAuth((event.target.value || undefined) as "apiKey" | "none" | "oauth" | undefined)
							}
							options={[
								{ value: "", label: t("providerCfg.form.authApiKeyDefault") },
								...options.auth.map(value => ({
									value,
									label:
										value === "apiKey"
											? t("providerCfg.form.authApiKey")
											: value === "none"
												? t("common.none")
												: value,
								})),
							]}
							value={auth ?? ""}
						/>

						<CheckRow
							checked={authHeader}
							disabled={locked}
							hint={t("providerCfg.form.authHeaderHint")}
							label={t("providerCfg.form.authHeader")}
							onChange={event => setAuthHeader(event.target.checked)}
						/>

						<div className="grid gap-4 sm:grid-cols-[2fr_1fr]">
							<Select
								disabled={locked}
								hint={t("providerCfg.form.discoveryHint")}
								label={t("providerCfg.form.discovery")}
								onChange={event =>
									setDiscoveryType(
										(event.target.value || undefined) as CustomProviderDiscoveryType | undefined,
									)
								}
								options={[
									{ value: "", label: t("providerCfg.form.discoveryNone") },
									...options.discovery.map(type => ({
										value: type,
										label: t(`providerCfg.discovery.${type}`),
									})),
								]}
								value={discoveryType ?? ""}
							/>
							<Input
								disabled={locked || !discoveryType}
								label={t("providerCfg.form.discoveryTimeout")}
								min={0}
								onChange={event =>
									setDiscoveryTimeout(event.target.value ? Number.parseInt(event.target.value, 10) : undefined)
								}
								type="number"
								value={discoveryTimeout ?? ""}
							/>
						</div>

						<CheckRow
							checked={disableStrictTools}
							disabled={locked}
							hint={t("providerCfg.form.disableStrictToolsHint")}
							label={t("providerCfg.form.disableStrictTools")}
							onChange={event => setDisableStrictTools(event.target.checked)}
						/>

						<Select
							disabled={locked}
							hint={t("providerCfg.form.transportHint")}
							label={t("providerCfg.form.transport")}
							onChange={event => setTransport((event.target.value || undefined) as "pi-native" | undefined)}
							options={[
								{ value: "", label: t("common.defaultParenthesized") },
								{ value: "pi-native", label: "pi-native" },
							]}
							value={transport ?? ""}
						/>

						<TextArea
							disabled={locked}
							error={errors.extraBody}
							hint={t("providerCfg.form.extraBodyHint")}
							label={t("providerCfg.form.extraBody")}
							mono
							onChange={event => {
								setExtraBody(event.target.value);
								clearErr("extraBody");
							}}
							placeholder={t("providerCfg.form.extraBodyPlaceholder")}
							rows={3}
							value={extraBody}
						/>

						<div>
							<FieldLabel as="span" className="mb-1.5">
								{t("providerCfg.form.headers")}
							</FieldLabel>
							<HeaderRowsEditor
								addClassName="mt-2"
								addDisabled={submitting}
								locked={locked}
								onAdd={() => setHeaders(prev => [...prev, { key: nextKey.current++, name: "", value: "" }])}
								onRemove={key => setHeaders(prev => prev.filter(item => item.key !== key))}
								onUpdate={updateHeader}
								readonly={readonly}
								rows={headers}
							/>
							{errors.headers && (
								<span className="mt-1.5 block text-sc-sm text-(--sc-danger)">{errors.headers}</span>
							)}
						</div>
					</div>
				)}
			</div>

			{submitError && (
				<Banner live title={submitError.message} variant="danger">
					<ErrorDetail error={submitError.cause} />
				</Banner>
			)}

			<div className="flex items-center justify-end gap-2 border-t border-(--sc-line) pt-4">
				<Button disabled={submitting} onClick={onCancel} variant="ghost">
					{t("providerCfg.form.cancel")}
				</Button>
				{!readonly && (
					<Button loading={submitting} type="submit" variant="primary">
						{t(editing ? "providerCfg.form.save" : "providerCfg.form.add")}
					</Button>
				)}
			</div>
		</form>
	);
}
