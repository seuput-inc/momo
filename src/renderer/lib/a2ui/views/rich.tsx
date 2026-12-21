/** Share the transcript's image isolation, file permissions and per-tab media streams.
 * Recheck paths here as restored and embedded surfaces need not have passed either tool. */
import { Suspense } from "react";
import { a2uiLocalPath } from "../../../../../resources/gui-bridge/modes/a2ui-rich-contracts";
import { MermaidBlock } from "../../../components/chat/MermaidBlock";
import { SvgBlock } from "../../../components/chat/SvgBlock";
import { Skeleton } from "../../../components/common";
import { chatMediaKind } from "../../../components/tools/media/chat-media";
import { FileCard } from "../../../components/tools/media/FileCard";
import { ChatMedia } from "../../../components/tools/media/ToolMedia";
import { lazyChunk } from "../../chunk-load";
import { useT } from "../../i18n";
import { PREVIEW_SCROLL_CODE } from "../../preview";
import { readText, type ViewProps } from "./props";

const LazyComparison = lazyChunk(() => import("./Diff"));

export function RichDiffView({ props }: ViewProps) {
	return (
		<Suspense fallback={<Skeleton className="h-16 w-full" />}>
			<LazyComparison props={props} />
		</Suspense>
	);
}

// MermaidBlock itself imports Mermaid only when a diagram mounts.
export function DiagramView({ props }: ViewProps) {
	const caption = readText(props.caption);
	const Block = props.kind === "mermaid" ? MermaidBlock : SvgBlock;
	if (typeof props.source !== "string") return null;
	return (
		<figure className="min-w-0">
			<Block code={props.source} maxHeightClass={PREVIEW_SCROLL_CODE} />
			{caption && (
				<figcaption className="mt-1 text-sc-sm text-(--sc-text-muted) [overflow-wrap:anywhere]">
					{caption}
				</figcaption>
			)}
		</figure>
	);
}

function Unavailable() {
	const t = useT();
	return <span className="text-sc-sm text-(--sc-text-muted)">{t("chat.media.unavailable")}</span>;
}

export function MediaView({ props }: ViewProps) {
	const path = a2uiLocalPath(props.url);
	if (!path) return <Unavailable />;
	const label = readText(props.description);
	const kind = props.kind === "audio" || props.kind === "video" ? props.kind : chatMediaKind(path);
	return kind ? <ChatMedia kind={kind} label={label} path={path} /> : <FileCard label={label} path={path} />;
}

export function FileView({ props }: ViewProps) {
	const path = a2uiLocalPath(props.path);
	return path ? <FileCard label={readText(props.label)} path={path} /> : <Unavailable />;
}
