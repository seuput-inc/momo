import { type ReactElement, useState } from "react";
import { basename } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { InlineNotice, PinchZoomArea } from "../common";
import { type MediaKind, useMediaSource } from "../panels/viewers/media-source";
import { useImageFile } from "../panels/viewers/use-file-read";
import { viewerStatusFallback } from "../panels/viewers/viewer-chrome";

type Source = { path: string; tabId: string | undefined; loading: ReactElement };

function Picture({ path, tabId, loading }: Source) {
	const t = useT();
	const state = useImageFile(path, tabId);
	const [failed, setFailed] = useState(false);
	if (state.status === "loading") return loading;
	if (state.status !== "ready") return viewerStatusFallback(state, path);
	if (failed) return <InlineNotice title={t("markdown.imageFailed")} tone="danger" />;
	return (
		<PinchZoomArea>
			<img
				alt={basename(path)}
				className="mx-auto max-h-[72dvh] max-w-full object-contain"
				onError={() => setFailed(true)}
				src={state.src}
			/>
		</PinchZoomArea>
	);
}

function Player({ path, tabId, kind, loading }: Source & { kind: MediaKind }) {
	const t = useT();
	const state = useMediaSource(path, tabId, kind);
	const [failed, setFailed] = useState(false);
	if (state.status === "unavailable" || failed) {
		return <InlineNotice title={t(failed ? "chat.media.unplayable" : "chat.media.unavailable")} tone="danger" />;
	}
	if (state.status === "idle" || state.status === "loading") return loading;
	if (state.status !== "ready") return viewerStatusFallback(state, path);
	const props = {
		"aria-label": basename(path),
		controls: true,
		onError: () => setFailed(true),
		src: state.url,
		tabIndex: 0,
	};
	return kind === "audio" ? (
		<audio className="m-3 w-[calc(100%-1.5rem)]" {...props} />
	) : (
		<video className="max-h-[72dvh] w-full object-contain" playsInline {...props} />
	);
}

export default function ChatMediaPreview({ kind, ...source }: Source & { kind: MediaKind | "image" }) {
	return kind === "image" ? <Picture {...source} /> : <Player {...source} kind={kind} />;
}
