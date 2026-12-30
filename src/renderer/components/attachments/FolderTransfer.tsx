import { X } from "lucide-react";
import { useCallback, useLayoutEffect, useRef, useState } from "react";
import type { FolderError, FolderPreview, FolderStatus, FolderTarget, PickedFolder } from "../../../shared/bot-folders";
import { ipcErrorCode } from "../../../shared/ipc-error-codes";
import { THIS_COMPUTER_PATH_TAB } from "../../../shared/ipc-types";
import { formatBytes, uiLocale } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { toast } from "../../stores/toast";
import { Button, IconButton, InlineNotice, ProgressBar } from "../common";
import { useStableCallback } from "../layout/composer/use-stable-callback";
import { revealFolder } from "../tools/media/file-actions";
import { FolderReview, type ReviewRow } from "./FolderReview";
import { ReceivedFiles, type ReceivedRow } from "./ReceivedFiles";
import type { Destination, FolderRequest } from "./use-folder-attach";

type Translate = ReturnType<typeof useT>;
type Complete = Extract<FolderStatus, { phase: "complete" }>;

function describe(error: FolderError, t: Translate) {
	switch (error.reason) {
		case "limitExceeded":
			return t("folders.limit");
		case "insufficientSpace":
			return [
				t("folders.space"),
				t("folders.required", { required: formatBytes(error.required), available: formatBytes(error.available) }),
			].join(" ");
		case "spaceUnknown":
		case "temporarySpaceUnknown":
			return t("folders.unknownSpace");
		case "accessDenied":
		case "unsafePath":
			return t("folders.denied");
		case "updateRequired":
			return t("folders.unsupported");
		case "disconnected":
			return t("folders.interrupted");
		case "cancelled":
			return t("folders.cancelled");
		case "unsupportedName":
			return t("folders.unsupportedName");
		case "nameCollision":
			return t("folders.collision");
		case "fileInUse":
			return t("folders.fileInUse");
		case "sourceChanged":
			return t("folders.changed");
		case "nothingToSend":
			return t("folders.noItems");
		case "link":
			return t("folders.link");
		case "invalidManifest":
		case "integrity":
		case "outOfOrder":
		case "restartRequired":
			return t("folders.invalid");
		default:
			return t("folders.failed");
	}
}

export function Inbox({ close }: { close: () => void }) {
	const t = useT();
	const load = useCallback(async () => {
		const api = window.omp.bots.folders;
		const result = await api.list();
		if (!result.ok) throw result.error;
		return result.items.map(({ key, label, status, directory, diskBytes, reservedBytes }): ReceivedRow => {
			const group = status === "complete" ? "complete" : status === "cleanupPending" ? "pending" : "incomplete";
			const id = key.slice(0, 12);
			return {
				id: key,
				label: status === "complete" && label?.trim() ? `${label} · ${id}` : t("folders.receipt", { id }),
				group,
				disk: diskBytes,
				detail: [
					group === "incomplete" ? t(`folders.${status}`) : "",
					reservedBytes ? t("folders.reserved", { size: formatBytes(reservedBytes) }) : "",
				]
					.filter(Boolean)
					.join(" · "),
				reveal:
					group === "complete" && directory ? () => revealFolder(directory, THIS_COMPUTER_PATH_TAB, t) : undefined,
				remove: async () => {
					const deleted = await api.remove(key);
					if (!deleted.ok) throw deleted.error;
				},
			};
		});
	}, [t]);
	return <ReceivedFiles load={load} close={close} />;
}

/** Each pick is separate. Preserve the post identity across a drop, but never reuse its approval after an edit. */
export function FolderBatch({
	request,
	destination,
	close,
}: {
	request: FolderRequest;
	destination: Destination | null;
	close: () => void;
}) {
	const t = useT();
	const [index, setIndex] = useState(0);
	const [{ target, label, audience }, setReview] = useState(request);
	const [changed, setChanged] = useState<"postChanged" | "destinationChanged">();
	const previousPaths = useStableCallback(() => destination?.previousPaths() ?? []);
	const blocked = useStableCallback((name?: string) => destination?.blocked?.(name));
	const next = useStableCallback(() => {
		if (index + 1 < request.names.length) setIndex(index + 1);
		else close();
	});
	const complete = useStableCallback((result: Complete, name: string) => {
		if (!destination || !target || changed) return;
		destination.onComplete(result, name, target);
		const { secrets, links, regenerable } = result.omitted;
		const count = secrets + links + regenerable;
		if (count) toast({ variant: "info", message: t("folders.omitted", { count }) });
		next();
	});
	if (target && destination && !changed) {
		if (label !== destination.label() || audience !== destination.audience) setChanged("destinationChanged");
		else if ("roomId" in target && target.text !== destination.text?.trim()) setChanged("postChanged");
	}
	if (changed && destination)
		return (
			<InlineNotice
				live
				tone="warning"
				title={t(`folders.${changed}`)}
				action={
					<>
						<Button size="sm" onClick={close}>
							{t("common.cancel")}
						</Button>
						<Button
							size="sm"
							onClick={() => {
								setReview({
									...request,
									target: destination.target(),
									label: destination.label(),
									audience: destination.audience,
								});
								setChanged(undefined);
							}}
						>
							{t("folders.reviewAgain")}
						</Button>
					</>
				}
			/>
		);
	return (
		<FolderTransfer
			key={index}
			dropped={request.names[index]}
			label={label}
			target={target}
			previousPaths={previousPaths}
			blocked={blocked}
			close={next}
			complete={complete}
		/>
	);
}

type Progress = Exclude<FolderStatus, { phase: "complete" | "failed" }> | { phase: "scanning" | "picking" };
type Review = { preview: FolderPreview; rows: ReviewRow[] };

export default function FolderTransfer({
	target,
	label,
	dropped,
	previousPaths,
	blocked,
	close,
	complete,
}: {
	target: FolderTarget | null;
	label: string;
	dropped?: string;
	previousPaths?: () => string[];
	blocked?: (name?: string) => string | undefined;
	close: () => void;
	complete: (folder: Complete, name: string) => void;
}) {
	const t = useT();
	const api = window.omp.bots.folders;
	const [progress, setProgress] = useState<Progress>({ phase: "picking" });
	const [review, setReview] = useState<Review>();
	const [failure, setFailure] = useState<string | { error: FolderError }>();
	const [name, setName] = useState(dropped);
	const [stopping, setStopping] = useState(false);
	const pick = useRef<PickedFolder | undefined>(undefined);
	const previewId = useRef<string | undefined>(undefined);
	const included = useRef<string[]>([]);
	const attempt = useRef(0);
	const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
	const release = (id: string) => void api.cancel(id).catch(() => {});
	// Navigation or a lost status reply can abandon a completed room grant before the draft takes it.
	const releasePreview = () => {
		if (previewId.current && target && "roomId" in target) release(previewId.current);
		previewId.current = undefined;
	};
	const scan = async (add: string[] = []) => {
		if (!target) return setFailure(t("folders.unavailable"));
		const reason = blocked?.(dropped);
		if (reason) return setFailure(reason);
		const current = ++attempt.current;
		setFailure(undefined);
		setReview(undefined);
		try {
			if (!pick.current) {
				setProgress({ phase: "picking" });
				const picked = await api.pick(dropped);
				if (current !== attempt.current) {
					if (picked) release(picked.selectionId);
					return;
				}
				if (!picked) return dropped ? setFailure(t("folders.cancelled")) : close();
				if (dropped && picked.name !== dropped) {
					release(picked.selectionId);
					return setFailure(t("folders.mismatch"));
				}
				pick.current = picked;
				setName(picked.name);
			}
			const selectionId = pick.current.selectionId;
			releasePreview();
			setProgress({ phase: "scanning" });
			const includeDirs = [...included.current, ...add];
			const answer = await api.scan({ selectionId, target, includeDirs, previousPaths: previousPaths?.() });
			if (current !== attempt.current) {
				if (answer.ok) release(answer.id);
				return;
			}
			if (!answer.ok) return setFailure({ error: answer.error });
			included.current = includeDirs;
			previewId.current = answer.id;
			const rows: ReviewRow[] = answer.problems.length
				? answer.problems.map(({ source, reason }) => ({
						name: source,
						reason: reason === "nameCollision" ? "collision" : "unsupportedName",
					}))
				: answer.excluded.map(({ source, reason }) => ({ name: source, reason }));
			setReview({ preview: answer, rows });
		} catch (error) {
			if (current !== attempt.current) return;
			const invalidPick = !pick.current && ipcErrorCode(error) === "invalid_path";
			setFailure(t(invalidPick ? (dropped ? "folders.mismatch" : "ipcError.invalid_path") : "folders.failed"));
		}
	};
	// One instance belongs to one immutable target and drop. Never replay an approval after navigation.
	// biome-ignore lint/correctness/useExhaustiveDependencies: the parent keys a transfer by destination
	useLayoutEffect(() => {
		let live = true;
		queueMicrotask(() => {
			if (live) void scan();
		});
		return () => {
			live = false;
			attempt.current++;
			clearTimeout(timer.current);
			releasePreview();
			if (pick.current) release(pick.current.selectionId);
		};
	}, []);
	const apply = async (choices: ReviewRow[]) => {
		if (!review || !target) return;
		const dirs = choices.filter(row => row.reason === "regenerable").map(row => row.name);
		if (dirs.length) return scan(dirs);
		const current = ++attempt.current;
		const id = review.preview.id;
		setReview(undefined);
		setProgress({ phase: "packing" });
		const fail = () => {
			if (current === attempt.current) setFailure(t("folders.interrupted"));
		};
		const poll = async () => {
			try {
				const status = await api.status(id);
				if (current !== attempt.current) return;
				if (status.phase === "failed") return setFailure({ error: status.error });
				if (status.phase === "complete") {
					const reason = blocked?.(pick.current?.name);
					if (reason) return setFailure(reason);
					const verified =
						"roomId" in target
							? "selectionId" in status && status.selectionId === id
							: "path" in status && !!status.path;
					if (!verified || status.kind !== review.preview.kind) return setFailure(t("folders.invalid"));
					previewId.current = undefined;
					complete(status, pick.current!.name);
					return;
				}
				setProgress(status);
				timer.current = setTimeout(() => void poll(), 350);
			} catch {
				fail();
			}
		};
		try {
			const answer = await api.start({
				id,
				target,
				secrets: choices.filter(row => row.reason === "secret").map(row => row.name),
			});
			if (current !== attempt.current) return;
			if (!answer.ok) return setFailure({ error: answer.error });
			await poll();
		} catch {
			fail();
		}
	};
	const stop = async () => {
		if (stopping) return;
		const current = ++attempt.current;
		clearTimeout(timer.current);
		setStopping(true);
		const id = previewId.current ?? pick.current?.selectionId;
		if (!previewId.current) {
			pick.current = undefined;
			included.current = [];
		}
		try {
			if (id) {
				const result = await api.cancel(id);
				if (!result.ok) throw result.error;
				if (previewId.current === id) previewId.current = undefined;
			}
			if (current === attempt.current) setFailure(t("folders.cancelled"));
		} catch {
			if (current === attempt.current) setFailure(t("folders.cancelFailed"));
		} finally {
			if (current === attempt.current) setStopping(false);
		}
	};
	if (review) {
		const { preview, rows } = review;
		const summary =
			preview.kind === "local"
				? t("folders.reference")
				: t("folders.total", {
						count: preview.totals.entries.toLocaleString(uiLocale()),
						size: formatBytes(preview.totals.bytes),
					});
		return (
			<FolderReview
				key={preview.id}
				title={(dropped && pick.current?.path) || name || ""}
				target={label}
				rows={rows}
				summary={summary}
				close={close}
				apply={selected => void apply(selected)}
			/>
		);
	}
	const value =
		progress.phase === "sending" && progress.total > 0
			? progress.sent / progress.total
			: progress.phase === "unpacking" && progress.total > 0
				? progress.written / progress.total
				: undefined;
	const phase =
		progress.phase === "picking" && dropped ? t("folders.drop", { name: dropped }) : t(`folders.${progress.phase}`);
	const message = typeof failure === "object" ? describe(failure.error, t) : failure;
	const showName = name && (typeof failure !== "object" || failure.error.reason !== "fileInUse");
	return (
		<div className="flex items-center gap-2 px-3 pt-2" data-folder-transfer="">
			<div className="min-w-0 flex-1">
				{failure ? (
					<InlineNotice
						live
						tone="warning"
						title={
							showName ? (
								<>
									<bdi>{name}</bdi> · {message}
								</>
							) : (
								message
							)
						}
						action={
							target && (
								<Button size="sm" onClick={() => void scan()}>
									{t("common.retry")}
								</Button>
							)
						}
					/>
				) : (
					<>
						<div role="status" className="truncate text-sc-xs text-(--sc-text-muted)">
							{[phase, name].filter(Boolean).join(" · ")}
						</div>
						<ProgressBar ariaLabel={phase} value={value} tone="progress" />
					</>
				)}
			</div>
			<IconButton
				label={t(failure ? "folders.removeDraft" : "folders.stop")}
				icon={<X />}
				disabled={stopping}
				onClick={failure ? close : () => void stop()}
			/>
		</div>
	);
}
