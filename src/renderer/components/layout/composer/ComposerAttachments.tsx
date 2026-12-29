/**
 * What goes along with the draft, above the field: the attached pictures (a saved draft's picture still being read
 * back is a still placeholder, one that is gone a warning chip that attaches it again), the files still uploading,
 * the folded pastes (each opens "Edit pasted text") and the chips of the draft's `@path` mentions. Each strip has
 * one tab stop and its own arrow keys (strip-roving.ts); Delete removes the focused item and focus returns to the
 * field. The picture strip, the upload chips and the paste chips are memoised: a keystroke re-renders none of them
 * unless what they show changed.
 */
import { AlertTriangle, ClipboardPaste, ImageIcon, TextCursorInput, X } from "lucide-react";
import { memo, type RefObject, useCallback, useDeferredValue, useMemo, useState } from "react";
import { removeFileMention } from "../../../../shared/file-mentions";
import { cx, uiLocale } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import {
	editPaste,
	expandPasteMarkerAsText,
	getPaste,
	pasteMarkerSpans,
	referencedPasteIds,
	releasePaste,
} from "../../../lib/paste-blobs";
import { type ComposerImage, type DraftPictureSlot, isReadyPicture, useComposerStore } from "../../../stores/composer";
import { Button, Chip, IconButton, Spinner, Tooltip } from "../../common";
import { ComposerThumbnail, imageSummary } from "./ComposerThumbnail";
import { MAX_COMPOSER_IMAGES } from "./composer-files";
import { DraftFileCards } from "./DraftFileCards";
import { PastedTextDialog } from "./PastedTextDialog";
import { useRovingStrip } from "./strip-roving";
import type { SendingFile } from "./use-composer-attach";

/** Drafts past this many characters let the chip scan trail a render behind the keystroke. */
const LONG_DRAFT_CHARS = 4000;

export function ComposerAttachments({
	text,
	pictureSlots,
	onAttachAgain,
	setText,
	sendingFiles,
	textareaRef,
	placeDraft,
	touch,
}: {
	text: string;
	/** The draft's picture strip, in order (stores/composer.ts `pictureSlots`). */
	pictureSlots: readonly DraftPictureSlot[];
	/** Open the file chooser: a saved picture that is gone is attached again by its name. */
	onAttachAgain: () => void;
	setText: (next: (current: string) => string) => void;
	sendingFiles: readonly SendingFile[];
	textareaRef: RefObject<HTMLTextAreaElement | null>;
	placeDraft: (next: string, caret: number) => void;
	/** A touch input: the pictures are one row that scrolls sideways. */
	touch: boolean;
}) {
	/** The folded paste open in "Edit pasted text". */
	const [editingPaste, setEditingPaste] = useState<number | null>(null);
	// Back to the field once a dialog or an item opened from a strip is gone (DI-22): a strip button that
	// vanished left typing nowhere.
	const focusField = useCallback(() => textareaRef.current?.focus(), [textareaRef]);
	const closePaste = useCallback(() => {
		setEditingPaste(null);
		// After the dialog's own focus restore (to the chip) has run.
		setTimeout(() => textareaRef.current?.focus(), 0);
	}, [textareaRef]);
	const savePaste = useCallback(
		(id: number, content: string) => {
			setText(current => editPaste(current, id, content));
			closePaste();
		},
		[setText, closePaste],
	);
	/** The field's own text: the draft a keystroke ago is what `text` can be on a long draft. */
	const fieldText = () => textareaRef.current?.value ?? text;
	const removeMentions = (paths: readonly string[]) => {
		const current = fieldText();
		const next = paths.reduce(removeFileMention, current);
		if (next !== current) placeDraft(next, next.length);
	};
	const removePastes = useCallback(
		(ids: readonly number[]) => {
			const el = textareaRef.current;
			el?.focus();
			let next = el?.value ?? "";
			// Last marker first: the earlier spans keep their offsets.
			for (const span of pasteMarkerSpans(next).reverse()) {
				if (!ids.includes(span.id)) continue;
				const end = next[span.end] === " " ? span.end + 1 : span.end;
				next = next.slice(0, span.start) + next.slice(end);
				releasePaste(span.id);
			}
			placeDraft(next, Math.min(el?.selectionStart ?? next.length, next.length));
		},
		[placeDraft, textareaRef],
	);
	const pasteAsText = useCallback(
		(id: number) => {
			const el = textareaRef.current;
			el?.focus();
			const expanded = expandPasteMarkerAsText(el?.value ?? "", id);
			if (expanded) placeDraft(expanded.text, expanded.at + expanded.length);
		},
		[placeDraft, textareaRef],
	);
	const chipSource = useDeferredValue(text);
	const pasteIds = useMemo(
		() => referencedPasteIds(text.length > LONG_DRAFT_CHARS ? chipSource : text),
		[text, chipSource],
	);
	const chips = pasteIds.map(id => {
		const blob = getPaste(id);
		return { id, lines: blob?.lineCount ?? 0, chars: blob?.charCount ?? 0 };
	});
	return (
		<>
			{pictureSlots.length > 0 && (
				<ImageStrip focusField={focusField} onAttachAgain={onAttachAgain} slots={pictureSlots} touch={touch} />
			)}
			{sendingFiles.length > 0 && <UploadChips files={sendingFiles} />}
			<PasteChips
				chips={chips}
				focusField={focusField}
				onAsText={pasteAsText}
				onEdit={setEditingPaste}
				onRemove={removePastes}
			/>
			<DraftFileCards
				focusField={focusField}
				onRemove={path => removeMentions([path])}
				onRemoveAll={removeMentions}
				text={text}
			/>
			<PastedTextDialog onAsText={pasteAsText} onClose={closePaste} onSave={savePaste} pasteId={editingPaste} />
		</>
	);
}

/** A strip place's identity across renders (its list key): previews are far too long to be keys themselves. */
const slotIds = new WeakMap<DraftPictureSlot, number>();
let nextSlotId = 0;
function slotKey(slot: DraftPictureSlot): number {
	let id = slotIds.get(slot);
	if (id === undefined) {
		id = ++nextSlotId;
		slotIds.set(slot, id);
	}
	return id;
}

const ImageStrip = memo(function ImageStrip({
	slots,
	focusField,
	onAttachAgain,
	touch,
}: {
	slots: readonly DraftPictureSlot[];
	focusField: () => void;
	onAttachAgain: () => void;
	touch: boolean;
}) {
	const t = useT();
	const remove = useComposerStore(s => s.removePictures);
	const roving = useRovingStrip<HTMLUListElement>(focusField);
	// One gallery for every thumbnail, built once per change of the pictures.
	const gallery = useMemo(
		() =>
			slots.flatMap((item, index) =>
				isReadyPicture(item) ? [{ src: item.preview, alt: t("input.attachmentAlt", { index: index + 1 }) }] : [],
			),
		[slots, t],
	);
	const removeFromButton = useCallback(
		(slot: DraftPictureSlot) => {
			remove(slot);
			// The button leaves with its picture: typing goes on in the field, never on <body>.
			focusField();
		},
		[remove, focusField],
	);
	const removeAll = useCallback(() => {
		remove();
		focusField();
	}, [remove, focusField]);
	const over = slots.length > MAX_COMPOSER_IMAGES;
	return (
		<ul
			aria-label={t("input.attachments")}
			className="omp-attach-strip flex flex-wrap items-center gap-2.5 px-3 pt-3"
			data-touch={touch || undefined}
			onFocus={roving.onFocus}
			onKeyDown={roving.onKeyDown}
			ref={roving.ref}
		>
			{slots.map((slot, index) =>
				isReadyPicture(slot) ? (
					<AttachedImage
						key={slotKey(slot)}
						gallery={gallery}
						image={slot}
						index={index}
						onRemove={remove}
						onRemoveButton={removeFromButton}
					/>
				) : slot.status === "missing" ? (
					<Chip
						as="li"
						data-draft-picture="missing"
						data-strip-item=""
						icon={<AlertTriangle aria-hidden />}
						key={slotKey(slot)}
						labelAttrs={{ "data-strip-stop": "" }}
						onClick={onAttachAgain}
						onRemove={() => removeFromButton(slot)}
						removeAttrs={{ "data-strip-remove": "", tabIndex: -1 }}
						removeLabel={t("input.removeAttachment", { index: index + 1 })}
						tone="warning"
						tooltip={t("input.draft.attachAgain", { name: slot.ref.name })}
					>
						#{index + 1} · {t("input.draft.attachAgain", { name: slot.ref.name })}
					</Chip>
				) : (
					// Being read back: a still placeholder of the thumbnail's size, never a warning before the read ends.
					<li className="relative shrink-0" data-draft-picture="pending" data-strip-item="" key={slotKey(slot)}>
						<span
							aria-label={t("input.attachmentAlt", { index: index + 1 })}
							className="omp-skeleton flex size-14 items-center justify-center rounded-(--sc-radius-lg) border border-(--sc-line) text-(--sc-text-muted)"
							data-strip-stop=""
							role="img"
							tabIndex={0}
							title={slot.ref.name}
						>
							<ImageIcon aria-hidden className="size-(--sc-icon-md)" />
						</span>
						<PictureNumber number={index + 1} />
						<IconButton
							className="omp-composer-attachment-remove absolute -top-2 -right-2"
							data-strip-remove=""
							icon={<X />}
							label={t("input.removeAttachment", { index: index + 1 })}
							onClick={() => removeFromButton(slot)}
							size="sm"
							tabIndex={-1}
							variant="secondary"
						/>
					</li>
				),
			)}
			<Tooltip
				content={over ? t("input.attachments.over", { count: slots.length, max: MAX_COMPOSER_IMAGES }) : ""}
				describe={false}
				hidden={!over}
			>
				<li
					className={cx(
						"inline-flex min-h-6 shrink-0 items-center gap-1 rounded-full border px-2 py-0.5 font-mono text-sc-xs tabular-nums",
						over
							? "border-(--sc-warning)/40 bg-(--sc-warning-soft) text-(--sc-warning-on-soft)"
							: "border-(--sc-line) bg-(--sc-surface-sidebar) text-(--sc-text-muted)",
					)}
					data-attachment-count={over ? "over" : "ok"}
					// The count is read with the strip's name; only the warning interrupts.
					role={over ? "status" : undefined}
				>
					{over && <AlertTriangle aria-hidden className="size-(--sc-icon-sm)" />}
					<span>{t("input.attachments.count", { count: slots.length, max: MAX_COMPOSER_IMAGES })}</span>
					{over && <span>{t("input.attachments.overShort")}</span>}
				</li>
			</Tooltip>
			{slots.length > 1 && (
				<li className="shrink-0">
					<Button data-strip-stop="" onClick={removeAll} size="sm" variant="ghost">
						{t("input.attachments.removeAll")}
					</Button>
				</li>
			)}
		</ul>
	);
});

export function PictureNumber({ number }: { number: number }) {
	return (
		<span
			aria-hidden
			className="pointer-events-none absolute bottom-0 left-0 rounded-(--sc-radius-sm) border border-(--sc-line) bg-(--sc-surface-sidebar) px-1 font-mono text-sc-xs text-(--sc-text) tabular-nums"
		>
			#{number}
		</span>
	);
}

const AttachedImage = memo(function AttachedImage({
	image,
	index,
	gallery,
	onRemove,
	onRemoveButton,
}: {
	image: ComposerImage;
	index: number;
	gallery: readonly { src: string; alt: string }[];
	onRemove: (image: ComposerImage) => void;
	onRemoveButton: (image: ComposerImage) => void;
}) {
	const t = useT();
	/** The picture's size once it has decoded: the tooltip names it beside the format and bytes. */
	const [dimensions, setDimensions] = useState<string | null>(null);
	const summary = imageSummary(image.content.mimeType, image.content.data);
	return (
		<li className="relative shrink-0" data-strip-item="">
			<ComposerThumbnail
				data={image.content.data}
				mimeType={image.content.mimeType}
				src={image.preview}
				alt={t("input.attachmentAlt", { index: index + 1 })}
				className="size-14 rounded-(--sc-radius-lg) border border-(--sc-line) bg-(--sc-surface-sidebar) object-cover shadow-(--sc-shadow-sm)"
				gallery={gallery}
				onLoad={event => {
					const { naturalWidth, naturalHeight } = event.currentTarget;
					setDimensions(naturalWidth > 0 ? `${naturalWidth}×${naturalHeight}` : null);
				}}
				onRemove={() => onRemove(image)}
				title={dimensions ? `${summary} · ${dimensions}` : summary}
			/>
			<PictureNumber number={index + 1} />
			<IconButton
				className="omp-composer-attachment-remove absolute -top-2 -right-2"
				data-strip-remove=""
				icon={<X />}
				label={t("input.removeAttachment", { index: index + 1 })}
				onClick={() => onRemoveButton(image)}
				size="sm"
				tabIndex={-1}
				variant="secondary"
			/>
		</li>
	);
});

const UploadChips = memo(function UploadChips({ files }: { files: readonly SendingFile[] }) {
	const t = useT();
	return (
		<ul aria-label={t("input.files.sendingList")} className="flex flex-wrap gap-1.5 px-3 pt-3">
			{files.map(({ id, name, share, cancel }) => {
				const chip = {
					as: "li" as const,
					"data-upload-chip": "",
					icon: <Spinner size="sm" />,
					children: (
						<span className="tabular-nums">
							{share === undefined
								? t("input.files.sending", { name })
								: t("input.files.sendingShare", {
										name,
										share: share.toLocaleString(uiLocale(), { style: "percent" }),
									})}
						</span>
					),
				};
				return cancel ? (
					<Chip {...chip} key={id} onRemove={cancel} removeLabel={t("input.files.stopSending", { name })} />
				) : (
					<Chip {...chip} key={id} />
				);
			})}
		</ul>
	);
});

interface PasteChipData {
	id: number;
	lines: number;
	chars: number;
}

/** The draft's folded pastes; re-rendered only when a marker or its size changes, not on every keystroke. */
const PasteChips = memo(
	function PasteChips({
		chips,
		onEdit,
		onAsText,
		onRemove,
		focusField,
	}: {
		chips: readonly PasteChipData[];
		onEdit: (id: number) => void;
		onAsText: (id: number) => void;
		onRemove: (ids: readonly number[]) => void;
		focusField: () => void;
	}) {
		const t = useT();
		const roving = useRovingStrip<HTMLUListElement>(focusField);
		if (chips.length === 0) return null;
		return (
			<ul
				aria-label={t("input.paste.listLabel")}
				className="omp-attach-row flex flex-wrap items-center gap-1.5 px-3 pt-3"
				onFocus={roving.onFocus}
				onKeyDown={roving.onKeyDown}
				ref={roving.ref}
			>
				{chips.map(({ id, lines, chars }) => (
					<Chip
						as="li"
						data-strip-item=""
						icon={<ClipboardPaste aria-hidden className="text-(--sc-text-muted)" />}
						key={id}
						labelAttrs={{ "data-paste-chip": id, "data-strip-stop": "" }}
						onClick={() => onEdit(id)}
						onRemove={() => onRemove([id])}
						removeAttrs={{ "data-strip-remove": "", tabIndex: -1 }}
						removeLabel={t("input.paste.remove", { id })}
						tooltip={t("input.paste.edit")}
						trailing={
							<IconButton
								icon={<TextCursorInput />}
								label={t("input.paste.asText", { id })}
								onClick={() => onAsText(id)}
								size="inline"
								tabIndex={-1}
							/>
						}
					>
						{/* The marker's own unit: lines past ten, else characters. */}
						<span className="tabular-nums">
							{lines > 10 ? t("input.paste.chip", { id, lines }) : t("input.paste.chipChars", { id, chars })}
						</span>
					</Chip>
				))}
				{chips.length > 1 && (
					<li className="shrink-0">
						<Button
							data-strip-stop=""
							onClick={() => onRemove(chips.map(chip => chip.id))}
							size="sm"
							variant="ghost"
						>
							{t("input.attachments.removeAll")}
						</Button>
					</li>
				)}
			</ul>
		);
	},
	(previous, next) =>
		previous.onEdit === next.onEdit &&
		previous.onAsText === next.onAsText &&
		previous.onRemove === next.onRemove &&
		previous.focusField === next.focusField &&
		previous.chips.length === next.chips.length &&
		previous.chips.every(
			(chip, index) =>
				chip.id === next.chips[index]?.id &&
				chip.lines === next.chips[index]?.lines &&
				chip.chars === next.chips[index]?.chars,
		),
);
