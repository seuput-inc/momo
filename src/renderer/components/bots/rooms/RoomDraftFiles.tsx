/**
 * The files of a group's box before they are posted, and of a post on its way: pictures as thumbnails that open full
 * size, the rest as chips that open the file's preview, and those still arriving with how far they are. One tab stop,
 * arrow keys and Delete as the composer's strips (`strip-roving.ts`).
 */
import { Folder, X } from "lucide-react";
import { type ReactNode, useCallback, useMemo, useState } from "react";
import { botFilesTab, roomFilesTab } from "../../../../shared/ipc-types";
import { ImageRuntime } from "../../../lib/a2ui/image-runtime";
import { uiLocale } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { activeTabCommand, type SessionRuntime, SessionRuntimeProvider } from "../../../stores/session-runtime-context";
import { ChatFilePreview } from "../../chat/ChatFilePreview";
import { Chip, IconButton, Spinner, ZoomableImage } from "../../common";
import { PictureNumber } from "../../layout/composer/ComposerAttachments";
import { useRovingStrip } from "../../layout/composer/strip-roving";
import { FileCard } from "../../tools/media/FileCard";
import { type RoomDraftFile, roomPictures } from "./room-drafts";

/**
 * The files the tab id `tabId` names for the cards, pictures and links inside, with a preview of their own: whatever
 * tab the window shows, they are read there (`FileCard`, its preview and menu).
 */
function FilesScope({ tabId, children, imagesOnly }: { tabId: string; children: ReactNode; imagesOnly?: boolean }) {
	const runtime = useMemo<SessionRuntime>(() => ({ tabId, command: activeTabCommand, stores: new Map() }), [tabId]);
	if (imagesOnly) return <ImageRuntime.Provider value={runtime}>{children}</ImageRuntime.Provider>;
	return (
		<SessionRuntimeProvider runtime={runtime}>
			<ChatFilePreview>{children}</ChatFilePreview>
		</SessionRuntimeProvider>
	);
}

/** The files of the groups `device` keeps (none: this computer). */
export function RoomFilesScope({
	device,
	children,
	imagesOnly,
}: {
	device: string | undefined;
	children: ReactNode;
	imagesOnly?: boolean;
}) {
	return (
		<FilesScope tabId={roomFilesTab(device)} imagesOnly={imagesOnly}>
			{children}
		</FilesScope>
	);
}

/** The files a bot writes of are on the computer it is on, `device` (none: this one), whichever keeps the group. */
export function BotFilesScope({
	bot,
	device,
	children,
}: {
	bot: string;
	device: string | undefined;
	children: ReactNode;
}) {
	return <FilesScope tabId={botFilesTab(bot, device)}>{children}</FilesScope>;
}

export function RoomDraftFiles({
	device,
	files,
	onRemove,
	focusField,
	posting = false,
}: {
	/** The paired computer the files went to, with the group; none: this one. */
	device: string | undefined;
	files: readonly RoomDraftFile[];
	onRemove: (id: string) => void;
	focusField: () => void;
	/** They go with a post already sent: only one still arriving can be stopped. */
	posting?: boolean;
}) {
	const t = useT();
	const roving = useRovingStrip<HTMLDivElement>(focusField);
	if (files.length === 0) return null;
	const pictures = roomPictures(files);
	return (
		<RoomFilesScope device={device}>
			<div
				aria-label={t("bots.groups.files.list")}
				className="omp-attach-strip flex flex-wrap items-center gap-2.5 px-3 pt-3"
				data-bot-room-draft-files
				onFocus={roving.onFocus}
				onKeyDown={roving.onKeyDown}
				ref={roving.ref}
				role="group"
			>
				{files.map(file => (
					<DraftFile
						file={file}
						key={file.id}
						number={file.preview ? pictures.indexOf(file) + 1 : undefined}
						onRemove={
							posting && (file.path || file.whole)
								? undefined
								: () => {
										onRemove(file.id);
										// The control leaves with its file: typing goes on in the field.
										focusField();
									}
						}
					/>
				))}
			</div>
		</RoomFilesScope>
	);
}

function DraftFile({ file, number, onRemove }: { file: RoomDraftFile; number?: number; onRemove?: () => void }) {
	const t = useT();
	const { name, path, preview, share } = file;
	/** A picture this page cannot draw (HEIC in Chromium) is a chip like any file. */
	const [undrawn, setUndrawn] = useState(false);
	const failed = useCallback(() => setUndrawn(true), []);
	if (file.folder) {
		const folder = {
			className: "max-w-full",
			tooltip: name,
			tone: file.folder.stale ? ("warning" as const) : ("default" as const),
			"data-room-draft-file": file.folder.stale ? "stale" : "ready",
			"data-strip-item": "",
			icon: <Folder aria-hidden />,
			children: <bdi className="truncate">{name}</bdi>,
		};
		return onRemove ? (
			<Chip
				{...folder}
				onRemove={onRemove}
				removeAttrs={{ "data-strip-remove": "", "data-strip-stop": "" }}
				removeLabel={t("fileCard.remove", { name })}
			/>
		) : (
			<Chip {...folder} />
		);
	}
	if (preview && number && !undrawn)
		return (
			<span className="relative shrink-0" data-room-draft-file={path ? "ready" : "sending"} data-strip-item="">
				<ZoomableImage
					alt={`#${number} ${name}`}
					className={`size-14 rounded-(--sc-radius-lg) border border-(--sc-line) bg-(--sc-surface-sidebar) object-cover shadow-(--sc-shadow-sm) ${path ? "" : "opacity-60"}`}
					onError={failed}
					src={preview}
					title={name}
				/>
				<PictureNumber number={number} />
				{!path && (
					<span className="pointer-events-none absolute inset-0 flex items-center justify-center" role="status">
						<Spinner size="sm" />
						<span className="sr-only">{t("input.files.sending", { name })}</span>
					</span>
				)}
				{onRemove && (
					<IconButton
						className="omp-composer-attachment-remove absolute -top-2 -right-2"
						data-strip-remove=""
						icon={<X />}
						label={t("fileCard.remove", { name })}
						onClick={onRemove}
						size="sm"
						tabIndex={-1}
						variant="secondary"
					/>
				)}
			</span>
		);
	const filename = number ? `#${number} ${name}` : name;
	if (path && onRemove) return <FileCard compact label={filename} onRemove={onRemove} path={path} />;
	const label = path
		? filename
		: share === undefined
			? t("input.files.sending", { name: filename })
			: t("input.files.sendingShare", {
					name: filename,
					share: share.toLocaleString(uiLocale(), { style: "percent" }),
				});
	const chip = {
		"data-room-draft-file": path ? "ready" : "sending",
		"data-strip-item": "",
		icon: path ? undefined : <Spinner size="sm" />,
		children: <span className="tabular-nums">{label}</span>,
	};
	return onRemove ? (
		<Chip
			{...chip}
			onRemove={onRemove}
			removeAttrs={{ "data-strip-remove": "", "data-strip-stop": "" }}
			removeLabel={t("input.files.stopSending", { name })}
		/>
	) : (
		<Chip {...chip} />
	);
}
