import { type ReactElement, useState } from "react";
import { basename } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { InlineNotice, MediaPlayer, PinchZoomArea } from "../common";
import { useFullPicture, useMediaSource } from "../panels/viewers/media-source";
import { useImageFile } from "../panels/viewers/use-file-read";
import { viewerStatusFallback } from "../panels/viewers/viewer-chrome";

type Source = { path: string; tabId: string | undefined; loading: ReactElement };

function Picture({ path, tabId, loading }: Source) {
	const t = useT();
	const state = useImageFile(path, tabId);
	const [failed, setFailed] = useState(false);
	const full = useFullPicture(state.status === "ready" && state.reduced ? path : undefined, tabId);
	if (state.status === "loading") return loading;
	if (state.status !== "ready") return viewerStatusFallback(state, path);
	if (failed) return <InlineNotice title={t("markdown.imageFailed")} tone="danger" />;
	return (
		<PinchZoomArea>
			<img
				alt={basename(path)}
				className="mx-auto max-h-[72dvh] max-w-full object-contain"
				onError={() => setFailed(true)}
				src={full ?? state.src}
			/>
		</PinchZoomArea>
	);
}

function Player({ path, tabId, kind, loading }: Source & { kind: "audio" | "video" }) {
	const t = useT();
	const state = useMediaSource(path, tabId, kind);
	const [failed, setFailed] = useState(false);
	if (state.status === "unavailable" || failed) {
		return <InlineNotice title={t(failed ? "chat.media.unplayable" : "chat.media.unavailable")} tone="danger" />;
	}
	if (state.status === "idle" || state.status === "loading") return loading;
	if (state.status !== "ready") return viewerStatusFallback(state, path);
	return (
		<MediaPlayer
			className={kind === "audio" ? "m-3 w-[calc(100%-1.5rem)]" : "max-h-[72dvh] w-full object-contain"}
			kind={kind}
			label={basename(path)}
			onError={() => setFailed(true)}
			opened
			src={state.url}
		/>
	);
}

export default function ChatMediaPreview({ kind, ...source }: Source & { kind: "audio" | "video" | "image" }) {
	return kind === "image" ? <Picture {...source} /> : <Player {...source} kind={kind} />;
}
