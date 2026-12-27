import type { LucideIcon } from "lucide-react";
import { useState } from "react";
import type { IpcFsFilePreviewResult } from "../../../../shared/ipc-types";
import { useT } from "../../../lib/i18n";
import { filePicture } from "../../panels/viewers/use-file-read";
import type { FileCardKind } from "./FileCard";
import { FileCardLive, FileCardPreview, type FileCardPreviewProps } from "./FileCardPreviews";

/** A host can return just a size and count, e.g. for an empty archive. Only actual content makes a card. */
export function drawablePreview(file: IpcFsFilePreviewResult) {
	const title = file.title?.trim();
	const lines = file.lines?.filter(line => line.trim()) ?? [];
	const table = file.tableRows?.some(row => row.some(cell => cell.trim())) ? file.tableRows : undefined;
	const thumbnail = filePicture(file);
	if (!thumbnail && !title && !lines.length && !table) return undefined;
	const count = file.countKind && file.count !== undefined ? { unit: file.countKind, count: file.count } : undefined;
	return { title, lines, table, thumbnail, count };
}

export type DrawnPreview = NonNullable<ReturnType<typeof drawablePreview>>;

interface Props extends FileCardPreviewProps {
	icon: LucideIcon;
	kind: FileCardKind;
	onOpen: () => void;
}

export function FileCardDetails({ icon: Icon, kind, onOpen, ...props }: Props) {
	const t = useT();
	const [playing, setPlaying] = useState(false);
	const { name, path, preview, source, tabId } = props;
	if (source === "model3d" || (source === "video" && playing)) {
		return (
			<span className="omp-file-card-view" data-live="" data-preview={source}>
				<FileCardLive
					name={name}
					onFailed={() => {
						setPlaying(false);
						onOpen();
					}}
					path={path}
					preview={preview}
					source={source}
					tabId={tabId}
				/>
			</span>
		);
	}
	const video = source === "video";
	return (
		<span className="omp-file-card-view" data-preview={source}>
			{/* controls-ok: the whole preview opens the file (its own buttons sit in the caption below) */}
			<button
				aria-label={t(video ? "fileCard.play" : "fileCard.previewName", { name })}
				className="omp-file-card-open"
				onClick={video ? () => setPlaying(true) : onOpen}
				// The name below opens the same preview; what plays in the card has only this.
				tabIndex={video ? undefined : -1}
				type="button"
			>
				<span aria-hidden className="omp-file-card-tile" data-kind={kind}>
					<Icon className="omp-file-card-tile-icon" />
				</span>
			</button>
			{/* What the file holds covers the tile once it is drawn; a click on it reaches the button below. */}
			<span className="omp-file-card-drawn">
				<FileCardPreview {...props} />
			</span>
		</span>
	);
}
