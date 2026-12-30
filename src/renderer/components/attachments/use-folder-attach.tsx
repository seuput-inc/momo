import { Suspense, useMemo, useState } from "react";
import type { FolderStatus, FolderTarget } from "../../../shared/bot-folders";
import { lazyChunk } from "../../lib/chunk-load";
import { useT } from "../../lib/i18n";
import { toast } from "../../stores/toast";
import { webRuntime } from "../../web/runtime";
import { useStableCallback } from "../layout/composer/use-stable-callback";
import type { FolderActions } from "./folder-menu";

const Transfer = lazyChunk(() => import("./FolderTransfer"));
const Inbox = lazyChunk(() => import("./FolderTransfer").then(module => ({ default: module.Inbox })));

interface Destination {
	target: FolderTarget;
	label: () => string;
	previousPaths: () => string[];
	blocked?: string;
	onComplete: (result: Extract<FolderStatus, { phase: "complete" }>, name: string) => void;
}

export function useFolderAttach(destination: Destination | null, focus: () => void) {
	const t = useT();
	const target = destination?.target ?? null;
	const [inbox, setInbox] = useState(false);
	const [request, setRequest] = useState<{ target: FolderTarget | null; label: string; names: string[] }>();
	const enabled = !webRuntime() && typeof window.omp?.bots?.folders?.pick === "function";
	const previousPaths = useStableCallback(() => destination?.previousPaths() ?? []);
	const blocked = useStableCallback(() => destination?.blocked);
	const begin = useStableCallback((names: string[] = []) => {
		if (!enabled) return;
		if (request) return toast({ variant: "warning", message: t("folders.multiple") });
		setRequest({ target, label: destination?.label() ?? "", names });
	});
	const canPick = !!target;
	const actions = useMemo<FolderActions | undefined>(
		() => (enabled ? { pick: canPick ? () => begin() : undefined, inbox: () => setInbox(true) } : undefined),
		[begin, enabled, canPick],
	);
	const close = useStableCallback(() => {
		if (request && request.names.length > 1) setRequest({ ...request, names: request.names.slice(1) });
		else {
			setRequest(undefined);
			focus();
		}
	});
	const complete = useStableCallback((result: Extract<FolderStatus, { phase: "complete" }>, name: string) => {
		if (!destination) return;
		destination.onComplete(result, name);
		const { secrets, links, regenerable } = result.omitted;
		const count = secrets + links + regenerable;
		if (count) toast({ variant: "info", message: t("folders.omitted", { count }) });
		close();
	});
	const drop = (files: readonly File[], directories: ReadonlySet<File>) => {
		if (!enabled || !directories.size) return files;
		begin(Array.from(directories, file => file.name));
		return files.filter(file => !directories.has(file));
	};
	const current = request && JSON.stringify(target) === JSON.stringify(request.target) ? request : undefined;
	if (request && !current) setRequest(undefined);
	return {
		actions,
		drop,
		pending: !!current,
		view:
			current || inbox ? (
				<Suspense fallback={null}>
					{current && (
						<Transfer
							key={current.names.length}
							dropped={current.names[0]}
							label={current.label}
							target={current.target}
							previousPaths={previousPaths}
							blocked={blocked}
							close={close}
							complete={complete}
						/>
					)}
					{inbox && <Inbox close={() => setInbox(false)} />}
				</Suspense>
			) : null,
	};
}
