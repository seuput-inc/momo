/**
 * Images through `fs.readImage` (sniffed data URL) shown with ZoomableImage;
 * audio and video through the shared media source (media-source.ts).
 */
import { useState } from "react";
import { inlineFailure } from "../../../lib/error-detail";
import { basename } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { ZoomableImage } from "../../common";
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
					src={state.src}
				/>
				{dimensions?.src === state.src && (
					<p className="mt-2 text-sc-xs text-(--sc-text-muted) tabular-nums" data-image-info>
						{t("fileViewer.imageInfo", { width: dimensions.width, height: dimensions.height })}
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
			{kind === "audio" ? (
				<audio className="w-full" controls src={state.url} />
			) : (
				<video className="max-h-full max-w-full" controls src={state.url} />
			)}
		</div>
	);
}
