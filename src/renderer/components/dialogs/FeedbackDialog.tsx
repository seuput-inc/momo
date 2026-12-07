/**
 * Feedback dialog: collects a bug/feature report with optional screenshot and
 * opt-in diagnostics, then hands it to GitHub's prefilled issue form.
 */

import { ExternalLink, ImagePlus } from "lucide-react";
import { type ClipboardEvent, type DragEvent, useEffect, useId, useRef, useState } from "react";
import { buildIssueUrl, FEEDBACK_KINDS, type FeedbackKind, formatErrorTail } from "../../../shared/feedback";
import type { SystemInfo } from "../../../shared/ipc-types";
import { formatBytes } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { copyImageBlob, shrinkImage } from "../../lib/image-actions";
import { openExternal } from "../../lib/open-external";
import { toastError } from "../../stores/toast";
import { useUiStore } from "../../stores/ui";
import { Button, Card, Checkbox, FieldLabel, Input, Modal, SegmentedChoice, SettingInfo, TextArea } from "../common";
import { DialogFooterActions } from "./picker-shell";

const LOG_TAIL_LINES = 20;
const PICTURE_MAX_BYTES = 10 * 1024 * 1024;
const firstImage = (files: FileList | null | undefined) => [...(files ?? [])].find(f => f.type.startsWith("image/"));

interface Picture {
	name: string;
	blob: Blob;
	url: string;
	shrunkFrom?: number;
}

export function FeedbackDialog() {
	const t = useT();
	const open = useUiStore(s => s.feedbackOpen);
	const prefill = useUiStore(s => s.feedbackPrefill);
	const close = useUiStore(s => s.closeFeedback);
	const kindLabelId = useId();
	const fileInputRef = useRef<HTMLInputElement>(null);

	const [kind, setKind] = useState<FeedbackKind>("bug");
	const [title, setTitle] = useState("");
	const [description, setDescription] = useState("");
	const [includeEnv, setIncludeEnv] = useState(true);
	const [includeErrors, setIncludeErrors] = useState(true);
	const [info, setInfo] = useState<SystemInfo | null>(null);
	const [errorTail, setErrorTail] = useState<readonly string[]>([]);
	const [picture, setPicture] = useState<Picture | null>(null);
	const [pictureError, setPictureError] = useState<string | null>(null);

	useEffect(() => () => (picture ? URL.revokeObjectURL(picture.url) : undefined), [picture]);

	const takePicture = async (file: File) => {
		setPictureError(null);
		let blob: Blob = file;
		if (file.size > PICTURE_MAX_BYTES) {
			const smaller = await shrinkImage(file, PICTURE_MAX_BYTES).catch(() => null);
			if (!smaller) return setPictureError(t("feedback.pictureTooLarge"));
			blob = smaller;
		}
		setPicture({
			name: file.name || "screenshot.png",
			blob,
			url: URL.createObjectURL(blob),
			...(blob === file ? {} : { shrunkFrom: file.size }),
		});
	};

	const onPaste = (e: ClipboardEvent) => {
		const file = firstImage(e.clipboardData.files);
		if (!file || e.clipboardData.getData("text/plain")) return;
		e.preventDefault();
		void takePicture(file);
	};
	const onDrop = (e: DragEvent) => {
		const file = firstImage(e.dataTransfer.files);
		if (!file) return;
		e.preventDefault();
		void takePicture(file);
	};

	useEffect(() => {
		if (!open) return;
		setTitle(prefill?.title ?? "");
		setDescription(prefill?.description ?? "");
		setKind("bug");
		setIncludeEnv(true);
		setIncludeErrors(true);
		setInfo(null);
		setErrorTail([]);
		setPicture(null);
		setPictureError(null);
		window.omp.system
			.info()
			.then(setInfo)
			.catch(() => {});
		window.omp.runtime
			.logTail(LOG_TAIL_LINES)
			.then(setErrorTail)
			.catch(() => setErrorTail([]));
	}, [open, prefill]);

	const errorPreview = formatErrorTail(errorTail);
	const envLine = info
		? t("feedback.envLine", {
				version: info.appVersion,
				platform: info.platform,
				arch: info.arch,
				electron: info.electron,
			})
		: null;
	const canSubmit = description.trim().length > 0;

	const submit = () => {
		if (!canSubmit) return;
		const url = buildIssueUrl({
			kind,
			title: title.trim() || description.trim().split("\n")[0].slice(0, 80),
			description,
			environment: includeEnv ? info : null,
			errors: includeErrors ? errorTail : [],
			prefillError: prefill?.error ?? null,
			picture: picture !== null,
		});
		if (picture)
			copyImageBlob(picture.blob).catch((error: unknown) =>
				toastError({ title: t("feedback.pictureCopyFailed"), error }),
			);
		openExternal(url);
		close();
	};

	return (
		<Modal
			footer={
				<DialogFooterActions
					cancelLabel={t("feedback.cancel")}
					onCancel={close}
					size="sm"
					submitLabel={t("feedback.submit")}
					submitProps={{ disabled: !canSubmit, icon: <ExternalLink />, onClick: submit }}
				/>
			}
			onClose={close}
			open={open}
			size="lg"
			title={t("feedback.title")}
		>
			<div className="space-y-4" onDragOver={e => e.preventDefault()} onDrop={onDrop} onPaste={onPaste}>
				<div>
					<FieldLabel as="span" id={kindLabelId}>
						{t("feedback.kind")}
					</FieldLabel>
					<SegmentedChoice
						aria-labelledby={kindLabelId}
						fit="content"
						onChange={setKind}
						optionAttr="data-feedback-kind"
						options={FEEDBACK_KINDS.map(value => ({ value, label: t(`feedback.kind.${value}`) }))}
						value={kind}
					/>
				</div>
				<Input
					label={t("feedback.summary")}
					maxLength={120}
					onChange={e => setTitle(e.target.value)}
					placeholder={t("feedback.summaryPlaceholder")}
					value={title}
				/>
				{prefill?.error && (
					<div>
						<FieldLabel as="span">{t("feedback.capturedError")}</FieldLabel>
						<Card className="max-h-24 overflow-auto" padding="sm" surface="2">
							<pre className="whitespace-pre-wrap break-words font-mono text-sc-xs text-(--sc-danger)">
								{prefill.error}
							</pre>
						</Card>
					</div>
				)}
				<TextArea
					label={t("feedback.description")}
					onChange={e => setDescription(e.target.value)}
					placeholder={t("feedback.descriptionPlaceholder")}
					required
					rows={6}
					value={description}
				/>
				<div data-feedback-picture>
					<FieldLabel as="span">{t("feedback.picture")}</FieldLabel>
					{picture ? (
						<Card className="flex items-center gap-3" padding="sm">
							<img
								alt={picture.name}
								className="h-14 w-20 shrink-0 rounded-(--sc-radius-sm) object-cover"
								src={picture.url}
							/>
							<div className="min-w-0 flex-1 text-sc-xs text-(--sc-text-muted)">
								<div className="truncate text-sc-sm text-(--sc-text)">{picture.name}</div>
								{picture.shrunkFrom
									? t("feedback.pictureShrunk", {
											from: formatBytes(picture.shrunkFrom),
											to: formatBytes(picture.blob.size),
										})
									: formatBytes(picture.blob.size)}
							</div>
							<Button onClick={() => setPicture(null)} size="sm" variant="ghost">
								{t("feedback.pictureRemove")}
							</Button>
						</Card>
					) : (
						<div className="flex flex-wrap items-center gap-2">
							<Button
								icon={<ImagePlus />}
								onClick={() => fileInputRef.current?.click()}
								size="sm"
								variant="secondary"
							>
								{t("feedback.pictureAdd")}
							</Button>
							<span className="text-sc-xs text-(--sc-text-muted)">{t("feedback.pictureDrop")}</span>
						</div>
					)}
					{pictureError && (
						<p className="mt-1 text-sc-md text-(--sc-danger)" role="alert">
							{pictureError}
						</p>
					)}
					{picture && <p className="mt-1 text-sc-md text-(--sc-text-muted)">{t("feedback.pictureHint")}</p>}
					<input
						accept="image/*"
						className="hidden"
						onChange={e => {
							const file = firstImage(e.target.files);
							e.target.value = "";
							if (file) void takePicture(file);
						}}
						ref={fileInputRef}
						type="file"
					/>
				</div>
				<Card className="space-y-2" data-feedback-include>
					<label className="flex items-start gap-2.5 text-sc-sm text-(--sc-text)" data-check-label>
						<Checkbox checked={includeEnv} className="mt-0.5" onChange={e => setIncludeEnv(e.target.checked)} />
						<span>
							{t("feedback.includeEnv")}
							{includeEnv && envLine && (
								<span className="block font-mono text-sc-xs break-all text-(--sc-text-muted)">{envLine}</span>
							)}
						</span>
					</label>
					<div>
						<div className="flex items-center gap-1.5" data-feedback-options>
							<label className="flex items-start gap-2.5 text-sc-sm text-(--sc-text)" data-check-label>
								<Checkbox
									checked={includeErrors}
									className="mt-0.5"
									onChange={e => setIncludeErrors(e.target.checked)}
								/>
								<span>{t("feedback.includeErrors")}</span>
							</label>
							<SettingInfo text={t("feedback.includeErrorsInfo")} />
						</div>
						{includeErrors && (
							<details className="mt-1 ml-6">
								<summary className="cursor-pointer text-sc-sm text-(--sc-text-muted) hover:text-(--sc-text-secondary)">
									{t("feedback.errorsPreview", { count: errorTail.length })}
								</summary>
								<pre className="mt-1 max-h-32 overflow-auto whitespace-pre-wrap break-words rounded-(--sc-radius-md) bg-(--sc-surface-elevated) p-2 font-mono text-sc-xs text-(--sc-text-muted)">
									{errorPreview || t("feedback.errorsEmpty")}
								</pre>
							</details>
						)}
					</div>
				</Card>
				<p className="text-sc-sm leading-relaxed text-(--sc-text-muted)">{t("feedback.note")}</p>
			</div>
		</Modal>
	);
}
