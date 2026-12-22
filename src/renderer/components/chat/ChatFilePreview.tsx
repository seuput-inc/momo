import { ExternalLink, PanelRightOpen, X } from "lucide-react";
import { type ReactNode, Suspense, useCallback, useState } from "react";
import { lazyChunk } from "../../lib/chunk-load";
import { basename } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { useRuntimeTabId } from "../../stores/session-runtime-context";
import { IconButton, InlineNotice, Modal, PanelErrorBoundary, PinchZoomArea } from "../common";
import { viewerKind } from "../panels/viewers/file-kind";
import { type MediaKind, useMediaSource } from "../panels/viewers/media-source";
import { useImageFile } from "../panels/viewers/use-file-read";
import { ViewerLoading, viewerStatusFallback } from "../panels/viewers/viewer-chrome";
import { defaultAppAction, FileLinkContext, previewFile, useFileSurface } from "../tools/media/file-actions";

const FileViewer = lazyChunk(() =>
	import("../panels/viewers/FileViewer").then(module => ({ default: module.FileViewer })),
);
const ignoreInfo = () => {};

interface Target {
	path: string;
	line?: number;
}

type Source = { path: string; tabId: string | undefined };

function Picture({ path, tabId }: Source) {
	const t = useT();
	const state = useImageFile(path, tabId);
	const [failed, setFailed] = useState(false);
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

function Player({ path, tabId, kind }: Source & { kind: MediaKind }) {
	const t = useT();
	const state = useMediaSource(path, tabId, kind);
	const [failed, setFailed] = useState(false);
	if (state.status === "unavailable" || failed) {
		return <InlineNotice title={t(failed ? "chat.media.unplayable" : "chat.media.unavailable")} tone="danger" />;
	}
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

function PreviewContent({ path, line, tabId }: Target & Source) {
	const kind = viewerKind(path);
	if (kind === "image") return <Picture path={path} tabId={tabId} />;
	if (kind === "video" || kind === "audio") return <Player kind={kind} path={path} tabId={tabId} />;
	return (
		<div className="h-[72dvh] min-h-0">
			<Suspense fallback={<ViewerLoading />}>
				<FileViewer line={line} onInfo={ignoreInfo} path={path} tabId={tabId} />
			</Suspense>
		</div>
	);
}

/** One preview per transcript, independent of the lifetime of its virtualized message rows. */
export function ChatFilePreview({ children }: { children: ReactNode }) {
	const t = useT();
	const tabId = useRuntimeTabId();
	const surface = useFileSurface(tabId);
	const [target, setTarget] = useState<Target | null>(null);
	const openLink = useCallback((path: string, dir: boolean, line?: number) => {
		if (dir) previewFile(path, true);
		else setTarget({ path, line });
	}, []);
	const close = () => setTarget(null);
	const name = basename(target?.path);
	const external = target && defaultAppAction({ path: target.path, tabId, surface, t });
	return (
		<FileLinkContext value={openLink}>
			{children}
			<Modal
				ariaLabel={name}
				bodyClassName="flex flex-col p-0"
				chromeless
				onClose={close}
				open={!!target}
				panelClassName={target && viewerKind(target.path) === "audio" ? undefined : "sm:w-[min(90vw,64rem)]!"}
			>
				{target && (
					<>
						<header
							className="flex h-12 shrink-0 items-center gap-1 border-b border-(--sc-line) pr-2 pl-4"
							data-dialog-nofocus=""
						>
							<h2 className="mr-2 min-w-0 flex-1 truncate text-sc-md font-semibold">{name}</h2>
							<IconButton
								icon={<PanelRightOpen />}
								label={t("fileCard.openInPanel")}
								onClick={() => {
									close();
									previewFile(target.path, false, target.line);
								}}
								size="lg"
							/>
							{external && (
								<IconButton
									icon={<ExternalLink />}
									label={external.label}
									onClick={external.onSelect}
									size="lg"
								/>
							)}
							<IconButton
								data-dialog-close=""
								icon={<X />}
								label={t("common.close")}
								onClick={close}
								size="lg"
								tooltip={false}
							/>
						</header>
						<PanelErrorBoundary key={target.path}>
							<PreviewContent {...target} tabId={tabId ?? undefined} />
						</PanelErrorBoundary>
					</>
				)}
			</Modal>
		</FileLinkContext>
	);
}
