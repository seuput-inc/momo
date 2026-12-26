/** Share the transcript's image isolation, file permissions and per-tab media streams.
 * Recheck paths here as restored and embedded surfaces need not have passed either tool. */
import { memo, Suspense, useState } from "react";
import { a2uiLocalPath } from "../../../../../resources/gui-bridge/modes/a2ui-rich-contracts";
import { isBotFilesTab } from "../../../../shared/ipc-types";
import { MermaidBlock } from "../../../components/chat/MermaidBlock";
import { SvgBlock } from "../../../components/chat/SvgBlock";
import { Skeleton } from "../../../components/common";
import { type ChatMediaKind, chatMediaKind } from "../../../components/tools/media/chat-media";
import { FileCard } from "../../../components/tools/media/FileCard";
import { ChatMedia } from "../../../components/tools/media/ToolMedia";
import { useTabFiles } from "../../../hooks/use-tab-files";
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

// Keep a lazy preview mounted across link changes even after its chunk becomes available synchronously.
const AssetFileCard = memo(FileCard);

/** A restored room can mount before the author's first link snapshot. A provisional read can
 * fail then. Give the reader a fresh attempt on first connection, then leave it in place. */
function LocalAsset({ path, label, kind }: { path: string; label: string; kind?: ChatMediaKind | null }) {
	const { tabId, device, waiting } = useTabFiles();
	const bot = isBotFilesTab(tabId);
	const provisional = bot && device && waiting === undefined;
	const [opened, setOpened] = useState((bot && waiting) || provisional ? null : tabId);
	if (opened !== tabId) {
		if (bot && waiting) return <Unavailable />;
		if (!provisional) setOpened(tabId);
	}
	const key = opened === tabId ? tabId : `pending:${tabId}`;
	return kind ? (
		<ChatMedia key={key} kind={kind} label={label} path={path} />
	) : (
		<AssetFileCard key={key} label={label} path={path} />
	);
}

export function MediaView({ props }: ViewProps) {
	const path = a2uiLocalPath(props.url);
	if (!path) return <Unavailable />;
	const label = readText(props.description);
	const kind = props.kind === "audio" || props.kind === "video" ? props.kind : chatMediaKind(path);
	return <LocalAsset key={path} kind={kind} label={label} path={path} />;
}

export function FileView({ props }: ViewProps) {
	const path = a2uiLocalPath(props.path);
	return path ? <LocalAsset key={path} label={readText(props.label)} path={path} /> : <Unavailable />;
}
