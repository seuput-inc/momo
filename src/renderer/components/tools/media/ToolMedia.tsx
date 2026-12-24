/**
 * Audio and video embedded in Markdown or returned by tools.
 * A player reads its file the way the Files viewer does, for the
 * tab it belongs to (a paired host's tab reads on that host), and only once it
 * nears the viewport, through the shared media source.
 */
import { FileAudio, FileVideo, type LucideIcon } from "lucide-react";
import { useMemo, useRef, useState } from "react";
import { useNearViewport } from "../../../hooks/use-near-viewport";
import { basename, formatBytes } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { useRuntimeTabId, useWorkspaceAccess } from "../../../stores/session-runtime-context";
import { MediaPlayer } from "../../common";
import { useMediaSource } from "../../panels/viewers/media-source";
import { filePicture, useFilePreview } from "../../panels/viewers/use-file-read";
import { type ChatMediaKind, type ToolMediaKind, toolResultMedia } from "./chat-media";
import { FileCard } from "./FileCard";
import { FileChip } from "./FileChip";
import { FileActions } from "./file-actions";
import { PathLink } from "./PathLink";

const MEDIA_ICONS: Record<ChatMediaKind, LucideIcon> = {
	video: FileVideo,
	audio: FileAudio,
};

/**
 * An inline player for an audio or video file: native controls, a video's
 * poster drawn by the computer that has it (none of the video is read before it
 * plays; its first frame when that computer draws none), never autoplaying
 * or looping, video muted until the user unmutes it.
 */
export function ChatMedia({ path, kind, label }: { path: string; kind: ChatMediaKind; label?: string }) {
	const t = useT();
	const tabId = useRuntimeTabId() ?? undefined;
	const ref = useRef<HTMLSpanElement>(null);
	const near = useNearViewport(ref);
	const workspace = useWorkspaceAccess();
	const state = useMediaSource(path, tabId, kind, workspace && near);
	const preview = useFilePreview(path, tabId, workspace && near && kind === "video");
	const [failedUrl, setFailedUrl] = useState<string | null>(null);

	const name = label || basename(path) || path;
	if (!workspace) return <span className="font-mono">{name}</span>;
	const Icon = MEDIA_ICONS[kind];
	const chipIcon = <Icon aria-hidden className="omp-file-chip-icon" />;
	const url = state.status === "ready" ? state.url : undefined;
	if (state.status === "unavailable" || (url && failedUrl === url)) {
		return (
			<FileChip
				actions={state.status !== "unavailable"}
				data-chat-media-unavailable={kind}
				icon={chipIcon}
				label={name}
				note={t(state.status === "unavailable" ? "chat.media.unavailable" : "chat.media.unplayable")}
				path={path}
			/>
		);
	}
	if (state.status === "tooLarge") {
		return (
			<FileChip
				actions
				data-chat-media-too-large={kind}
				icon={chipIcon}
				label={name}
				note={t("chat.media.tooLarge", { size: formatBytes(state.size) })}
				path={path}
			/>
		);
	}
	const loading = state.status === "loading";
	return (
		<span className="omp-chat-media" data-chat-media={kind} data-state={state.status} ref={ref}>
			{kind === "video" ? (
				<span className="omp-chat-media-frame" aria-busy={loading || undefined}>
					{url ? (
						<MediaPlayer
							kind="video"
							label={name}
							muted
							onError={() => setFailedUrl(url)}
							poster={filePicture(preview)}
							posterComing={preview === undefined}
							src={url}
						/>
					) : (
						<Icon aria-hidden className="omp-chat-media-placeholder" />
					)}
				</span>
			) : url ? (
				<MediaPlayer kind="audio" label={name} onError={() => setFailedUrl(url)} src={url} />
			) : (
				<span className="omp-chat-media-audio-slot" aria-busy={loading || undefined}>
					<Icon aria-hidden className="omp-chat-media-placeholder" />
				</span>
			)}
			{loading ? (
				<span className="sr-only" role="status">
					{t("chat.media.loading")}
				</span>
			) : null}
			<span className="omp-chat-media-caption">
				<PathLink preview path={path} className="omp-chat-media-name font-mono">
					{name}
				</PathLink>
				<FileActions name={name} path={path} />
			</span>
		</span>
	);
}

/** What a tool made or showed, in place: a player, or a 3D model's viewer. */
export function ToolMediaItem({ path, kind }: { path: string; kind: ToolMediaKind }) {
	return kind === "model3d" ? <FileCard path={path} /> : <ChatMedia kind={kind} path={path} />;
}

/** The audio, video and 3D models a finished tool call produced or showed. */
export function ToolResultMedia({
	toolName,
	args,
	result,
}: {
	toolName: string;
	args: Record<string, unknown>;
	result: unknown;
}) {
	const media = useMemo(() => toolResultMedia(toolName, args, result), [toolName, args, result]);
	if (media.length === 0) return null;
	return (
		<div className="omp-tool-media">
			{media.map(item => (
				<ToolMediaItem key={item.path} kind={item.kind} path={item.path} />
			))}
		</div>
	);
}
