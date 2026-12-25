import { ExternalLink, PanelRightOpen, X } from "lucide-react";
import { type ReactNode, Suspense, useCallback, useState } from "react";
import { isBotFilesTab, isRoomFilesTab } from "../../../shared/ipc-types";
import { lazyChunk } from "../../lib/chunk-load";
import { basename } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { useRuntimeTabId } from "../../stores/session-runtime-context";
import { IconButton, Modal, PanelErrorBoundary, Skeleton } from "../common";
import { viewerKind } from "../panels/viewers/file-kind";
import {
	defaultAppAction,
	FileLinkContext,
	previewFile,
	revealFolder,
	useFileSurface,
} from "../tools/media/file-actions";

// Keep the modal and its focus handling synchronous while only the selected viewer loads.
const ChatMediaPreview = lazyChunk(() => import("./ChatMediaPreview"));
const FileViewer = lazyChunk(() =>
	import("../panels/viewers/FileViewer").then(module => ({ default: module.FileViewer })),
);
const ignoreInfo = () => {};

interface Target {
	path: string;
	line?: number;
}

function PreviewContent({ path, line, tabId }: Target & { tabId: string | undefined }) {
	const t = useT();
	const kind = viewerKind(path);
	// Keep the same placeholder until both the code and the media are ready.
	const loading = (
		<div aria-label={t("filesPanel.reading")} className="p-4" role="status">
			<Skeleton className="h-48" />
		</div>
	);
	if (kind === "image" || kind === "video" || kind === "audio") {
		return (
			<Suspense fallback={loading}>
				<ChatMediaPreview kind={kind} loading={loading} path={path} tabId={tabId} />
			</Suspense>
		);
	}
	return (
		<div className="h-[72dvh] min-h-0">
			<Suspense fallback={loading}>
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
	const ofBot = isBotFilesTab(tabId);
	const openLink = useCallback(
		(path: string, dir: boolean, line?: number) => {
			if (!dir) setTarget({ path, line });
			else if (ofBot) revealFolder(path, tabId, t);
			else previewFile(path, true);
		},
		[ofBot, tabId, t],
	);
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
							{!isRoomFilesTab(tabId) && !ofBot && (
								<IconButton
									icon={<PanelRightOpen />}
									label={t("fileCard.openInPanel")}
									onClick={() => {
										close();
										previewFile(target.path, false, target.line);
									}}
									size="lg"
								/>
							)}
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
