/**
 * Images through `fs.readImage` (a sniffed data URL, a small copy of a large file) shown with ZoomableImage, whose
 * viewer draws the original; audio and video through the shared media source (media-source.ts).
 */
import { useState } from "react";
import { inlineFailure } from "../../../lib/error-detail";
import { basename } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { MediaPlayer, ZoomableImage } from "../../common";
import { useMediaSource } from "./media-source";
import { useImageFile } from "./use-file-read";
import {
	OpenInPreviewButton,
	useReportStateInfo,
	ViewerFailure,
	ViewerToolbar,
	viewerStatusFallback,
} from "./viewer-chrome";

interface MediaViewProps {
	path: string;
	tabId: string | undefined;
}

export function ImageView({ path, tabId }: MediaViewProps) {
	const t = useT();
	const state = useImageFile(path, tabId);
	const [dimensions, setDimensions] = useState<{ src: string; width: number; height: number } | null>(null);
	useReportStateInfo(state);
	if (state.status !== "ready") return viewerStatusFallback(state, path);
	const info =
		state.reduced && state.width && state.height
			? { width: state.width, height: state.height }
			: dimensions?.src === state.src && !state.reduced
				? dimensions
				: undefined;
	return (
		<div className="flex h-full min-h-0 flex-col" data-viewer="image">
			{/* An SVG can be a whole page (scripts, links): the Preview shows it as one. */}
			{/\.svg$/i.test(path) && (
				<ViewerToolbar>
					<OpenInPreviewButton path={path} tabId={tabId} />
				</ViewerToolbar>
			)}
			<div className="min-h-0 flex-1 overflow-auto p-3">
				<ZoomableImage
					alt={basename(path)}
					className="h-auto max-w-full"
					onLoad={e =>
						setDimensions({
							src: state.src,
							width: e.currentTarget.naturalWidth,
							height: e.currentTarget.naturalHeight,
						})
					}
					path={path}
					reduced={state.reduced}
					src={state.src}
				/>
				{info && (
					<p className="mt-2 text-sc-xs text-(--sc-text-muted) tabular-nums" data-image-info>
						{t("fileViewer.imageInfo", { width: info.width, height: info.height })}
					</p>
				)}
			</div>
		</div>
	);
}

export function AvView({ path, tabId, kind }: MediaViewProps & { kind: "audio" | "video" }) {
	const t = useT();
	const state = useMediaSource(path, tabId, kind);
	useReportStateInfo(state);
	if (state.status === "unavailable") {
		return <ViewerFailure failure={inlineFailure(state.error, t("filesPanel.readFailed"))} />;
	}
	if (state.status !== "ready") return viewerStatusFallback(state, path);
	return (
		<div className="flex h-full items-start justify-center overflow-auto p-3" data-viewer={kind}>
			<MediaPlayer
				className={kind === "audio" ? "w-full" : "max-h-full max-w-full"}
				kind={kind}
				label={basename(path)}
				opened
				src={state.url}
			/>
		</div>
	);
}
