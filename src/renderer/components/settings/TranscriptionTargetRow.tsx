/**
 * Settings › Agent behavior › Dictation › Transcription: where a take becomes text. On this computer (stock's speech
 * model, the default: nothing leaves it), or an OpenAI-compatible service the person sets up here (Orca's
 * `OpenAiCompatibleProviderDialog.tsx`, MIT, commit d75eb51c: base URL, model, optional key). The key goes one way:
 * typed here, sent to main once, never read back; the row only knows whether one is stored. A page without the
 * permission (a paired device without accounts) shows no row.
 */
import { useCallback, useEffect, useId, useState } from "react";
import {
	isSameOpenAiCompatibleEndpoint,
	TRANSCRIPTION_TARGET_ROW_ID,
	type TranscriptionTargetKind,
	type TranscriptionTargetRequest,
	type TranscriptionTargetState,
	transcriptionUrlProblem,
} from "../../../shared/transcription-target";
import { useT } from "../../lib/i18n";
import { toastError } from "../../stores/toast";
import { Button, Input, Select } from "../common";
import { SettingsRow } from "./SettingsLayout";

export function TranscriptionTargetRow() {
	const t = useT();
	const [state, setState] = useState<TranscriptionTargetState | null>(null);
	/** The service is being set up or edited (shown while it is chosen, or picked without one saved). */
	const [editing, setEditing] = useState(false);
	const [baseUrl, setBaseUrl] = useState("");
	const [model, setModel] = useState("");
	const [apiKey, setApiKey] = useState("");
	const [pending, setPending] = useState(false);
	const [error, setError] = useState<string | null>(null);
	const ids = { baseUrl: useId(), model: useId(), apiKey: useId() };

	const adopt = useCallback((next: TranscriptionTargetState) => {
		setState(next);
		setBaseUrl(next.provider?.baseUrl ?? "");
		setModel(next.provider?.model ?? "");
		setApiKey("");
		setError(null);
	}, []);

	useEffect(() => {
		let live = true;
		window.omp.transcriptionTarget
			.command({ action: "get" })
			.then(next => {
				if (!live) return;
				adopt(next);
				setEditing(next.active === "openai-compatible");
			})
			.catch(() => {});
		return () => {
			live = false;
		};
	}, [adopt]);

	const run = async (request: TranscriptionTargetRequest): Promise<boolean> => {
		setPending(true);
		try {
			adopt(await window.omp.transcriptionTarget.command(request));
			return true;
		} catch (cause) {
			setError(cause instanceof Error ? cause.message : String(cause));
			if (request.action !== "save") toastError({ title: t("settings.dictation.serviceSaveFailed"), error: cause });
			return false;
		} finally {
			setPending(false);
		}
	};

	if (!state) return null;
	const provider = state.provider;
	const choice: TranscriptionTargetKind = editing ? "openai-compatible" : state.active;
	const urlProblem = baseUrl.trim() ? transcriptionUrlProblem(baseUrl) : null;
	const keepsKey = provider?.hasApiKey === true && isSameOpenAiCompatibleEndpoint(provider.baseUrl, baseUrl);
	const canSave = !pending && baseUrl.trim() !== "" && urlProblem === null && model.trim() !== "";

	const choose = (next: TranscriptionTargetKind) => {
		setError(null);
		if (next === "local") {
			setEditing(false);
			if (state.active !== "local") void run({ action: "use", target: "local" });
			return;
		}
		setEditing(true);
		if (provider && state.active !== "openai-compatible") void run({ action: "use", target: "openai-compatible" });
	};

	const save = async () => {
		if (!canSave) return;
		await run({ action: "save", provider: { baseUrl, model, ...(apiKey ? { apiKey } : {}) } });
	};

	return (
		<SettingsRow
			control={
				<Select
					aria-label={t("settings.dictation.target")}
					disabled={pending}
					onChange={event => choose(event.target.value as TranscriptionTargetKind)}
					options={[
						{ value: "local", label: t("settings.dictation.targetLocal") },
						{ value: "openai-compatible", label: t("settings.dictation.targetService") },
					]}
					value={choice}
				/>
			}
			description={t("settings.dictation.targetDesc")}
			footer={
				choice === "openai-compatible" ? (
					<form
						className="flex max-w-120 flex-col gap-2 py-1"
						data-transcription-service
						onSubmit={event => {
							event.preventDefault();
							void save();
						}}
					>
						<Input
							disabled={pending}
							error={urlProblem ?? undefined}
							id={ids.baseUrl}
							label={t("settings.dictation.baseUrl")}
							mono
							onChange={event => setBaseUrl(event.target.value)}
							placeholder={t("settings.dictation.baseUrlPlaceholder")}
							spellCheck={false}
							value={baseUrl}
						/>
						<Input
							disabled={pending}
							id={ids.model}
							label={t("settings.dictation.model")}
							mono
							onChange={event => setModel(event.target.value)}
							placeholder={t("settings.dictation.modelPlaceholder")}
							spellCheck={false}
							value={model}
						/>
						<Input
							autoComplete="off"
							disabled={pending}
							error={provider?.needsReentry ? t("settings.dictation.apiKeyReentry") : undefined}
							hint={t("settings.dictation.keyNote")}
							id={ids.apiKey}
							label={t("settings.dictation.apiKey")}
							onChange={event => setApiKey(event.target.value)}
							placeholder={
								keepsKey ? t("settings.dictation.apiKeyKept") : t("settings.dictation.apiKeyOptional")
							}
							spellCheck={false}
							type="password"
							value={apiKey}
						/>
						{error && (
							<p className="text-sc-xs text-(--sc-danger)" data-transcription-error role="alert">
								{error}
							</p>
						)}
						<div className="flex items-center gap-2">
							<Button disabled={!canSave} size="sm" type="submit" variant="secondary">
								{t("settings.dictation.serviceSave")}
							</Button>
							{provider && (
								<Button
									disabled={pending}
									onClick={() => {
										setEditing(false);
										void run({ action: "remove" });
									}}
									size="sm"
									variant="ghost"
								>
									{t("settings.dictation.serviceRemove")}
								</Button>
							)}
						</div>
					</form>
				) : undefined
			}
			id={TRANSCRIPTION_TARGET_ROW_ID}
			label={t("settings.dictation.target")}
		/>
	);
}
