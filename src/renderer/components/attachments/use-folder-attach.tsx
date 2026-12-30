import { Suspense, useMemo, useState } from "react";
import type { FolderStatus, FolderTarget } from "../../../shared/bot-folders";
import { lazyChunk } from "../../lib/chunk-load";
import { useT } from "../../lib/i18n";
import { toast } from "../../stores/toast";
import { webRuntime } from "../../web/runtime";
import { Button, InlineNotice } from "../common";
import { useStableCallback } from "../layout/composer/use-stable-callback";
import type { FolderActions } from "./folder-menu";

const Batch = lazyChunk(() => import("./FolderTransfer").then(module => ({ default: module.FolderBatch })));
const Inbox = lazyChunk(() => import("./FolderTransfer").then(module => ({ default: module.Inbox })));

export interface Destination {
	scope: string;
	target: () => FolderTarget;
	text?: string;
	audience?: string;
	label: () => string;
	previousPaths: () => string[];
	blocked?: (name?: string) => string | undefined;
	onComplete: (result: Extract<FolderStatus, { phase: "complete" }>, name: string, target: FolderTarget) => void;
}

export interface FolderRequest {
	scope?: string;
	target: FolderTarget | null;
	label: string;
	audience?: string;
	names: string[];
}

export function useFolderAttach(destination: Destination | null, focus: () => void) {
	const t = useT();
	const scope = destination?.scope;
	const [inbox, setInbox] = useState(false);
	const [request, setRequest] = useState<FolderRequest | { scope?: string; refused: true }>();
	const web = webRuntime();
	const enabled = !web && typeof window.omp?.bots?.folders?.pick === "function";
	const begin = useStableCallback((names: string[] = []) => {
		if (!enabled) return;
		if (request) return toast({ variant: "warning", message: t("folders.multiple") });
		setRequest({
			scope,
			target: destination?.target() ?? null,
			label: destination?.label() ?? "",
			audience: destination?.audience,
			names,
		});
	});
	const canPick = !!destination;
	const actions = useMemo<FolderActions | undefined>(
		() => (enabled ? { pick: canPick ? () => begin() : undefined, inbox: () => setInbox(true) } : undefined),
		[begin, enabled, canPick],
	);
	const close = useStableCallback(() => {
		setRequest(undefined);
		focus();
	});
	const drop = (files: readonly File[], directories: ReadonlySet<File>, accept: (files: readonly File[]) => void) => {
		// A web page has no folder grant. Keep the whole drop out of file intake and hold the
		// draft until the sender has seen the refusal, even if the folder looks like an image.
		if (web && (directories.size || files.some(file => file.webkitRelativePath))) {
			setRequest({ scope, refused: true });
			return;
		}
		if (!enabled || !directories.size) return accept(files);
		// Include image markers in the group text before binding a folder to this post.
		accept(files.filter(file => !directories.has(file)));
		begin(Array.from(directories, file => file.name));
	};
	const current = request?.scope === scope ? request : undefined;
	if (request && !current) setRequest(undefined);
	return {
		actions,
		begin,
		drop,
		pending: !!current,
		view:
			current || inbox ? (
				<Suspense fallback={null}>
					{current &&
						("refused" in current ? (
							<InlineNotice
								live
								tone="warning"
								title={t("folders.webDrop")}
								action={
									<Button size="sm" onClick={close}>
										{t("common.close")}
									</Button>
								}
							/>
						) : (
							<Batch request={current} destination={destination} close={close} />
						))}
					{inbox && <Inbox close={() => setInbox(false)} />}
				</Suspense>
			) : null,
	};
}
