import { CirclePause, History, WifiOff } from "lucide-react";
import { useEffect, useState } from "react";
import { compactionRunningKey } from "../../lib/compaction-action";
import { formatClock, formatDuration, formatElapsed } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { abortActiveTurn, describeTurnError, isRenderableMessageText } from "../../lib/messages";
import { useNowTick } from "../../lib/now-tick";
import { renderableTail } from "../../lib/streaming-markdown";
import { useTabRpc } from "../../lib/tab-rpc";
import type { MessagesStore } from "../../stores/messages";
import { useHostView } from "../../stores/remote";
import { useSessionStore } from "../../stores/session";
import { useRuntimeTabId } from "../../stores/session-runtime-context";
import { useAwaitingConnection, useCutOff, useResuming, useTabsStore } from "../../stores/tabs";
import { toastError } from "../../stores/toast";
import { useUiStore } from "../../stores/ui";
import { Button, Kbd, SettingInfo, Spinner } from "../common";
import { hasStreamingReply, streamingReplyText } from "./bots/quiet-turns";
import { withoutPendingVisualDirectiveTail } from "./inline-visual-directive";
import { StreamingText } from "./StreamingText";
import { WorkCardPending, WorkFrame } from "./WorkPending";

/** A work row's turn frame; the pending card takes the same one so the run fills it in place. */
export const WORK_TURN_CLASS =
	"omp-process-turn ps-(--sc-editorial-inset) pe-(--sc-editorial-edge) pt-(--sc-prompt-gap) pb-0.5";

// The first visible reply mounts with its text. StreamingText holds back a bare numbered
// list marker or an unfinished visual directive, even though either can contain letters or digits.
export function showsReplyText(state: MessagesStore): boolean {
	if (!state.streamingMessage) return false;
	if (!/^\s*(?:\d|::)/.test(state.streamingText)) return hasStreamingReply(state);
	const text = streamingReplyText(state);
	// Only the last line can be held back. Avoid rescanning a growing numbered list on each delta.
	const newline = text.indexOf("\n");
	if (newline >= 0 && isRenderableMessageText(text.slice(0, newline))) return true;
	return isRenderableMessageText(withoutPendingVisualDirectiveTail(renderableTail(text)));
}

/** The in-flight reply's text as its own answer turn, where its finalized answer row lands. */
export function StreamingReply() {
	return (
		<div className="omp-streaming-turn omp-assistant-turn group flex px-6">
			<div className="omp-transcript-content min-w-0">
				<StreamingText />
			</div>
		</div>
	);
}

/**
 * Live status row for the windows where the agent is busy but the transcript
 * has nothing to show yet — the GUI counterpart of the TUI's loader line:
 *
 * - retry: `Retrying (a/b) in Ns…` for the auto-retry delay/attempt window,
 *   with the humanized reason ("Can't connect") and the raw failure detail.
 *   Enhancement over the TUI: N counts down live instead of freezing at the
 *   initial delay.
 * - compaction: what is happening to the conversation in plain words and
 *   how long it has run ("Summarizing the conversation so far · 42s"), with
 *   the why, what stays and how long the last one took behind its (i).
 * - waiting: between turn_start and the first streamed event, only a
 *   spinner — on the turn's last work row when there is one (`attached`, so
 *   this row renders nothing), else in place of the reply about to stream.
 *
 * Retry and compaction carry the Esc interrupt hint (App routes Esc →
 * rpc.abort), matching the TUI's `[esc]` / `(esc to cancel)` suffixes; retry
 * also offers recovery: change model, or stop the response.
 */
export function TurnStatusRow({ attached = false }: { attached?: boolean }) {
	const t = useT();
	const rpc = useTabRpc();
	const tabId = useRuntimeTabId();
	const retryInfo = useSessionStore(s => s.retryInfo);
	const compactionInfo = useSessionStore(s => s.compactionInfo);
	const awaitingConnection = useAwaitingConnection();
	const resuming = useResuming();
	const cutOff = useCutOff();
	const waitHost = useHostView(useTabsStore(s => s.tabs.find(tab => tab.id === awaitingConnection)?.device));
	const awaitingModelSince = useSessionStore(s => s.awaitingModelSince);
	const now = Date.now();
	// The shared once-a-second clock, only while a compaction runs: its elapsed time.
	const compactingNow = useNowTick(compactionInfo != null);
	const compactionRuns = useSessionStore(s => s.compactionRuns);
	// Clock for the retry countdown only; it never runs for a model wait (the row
	// is mounted for the whole session).
	const [, setNowTick] = useState(0);
	useEffect(() => {
		if (!retryInfo) return;
		const timer = setTimeout(() => setNowTick(tick => tick + 1), 1000);
		return () => clearTimeout(timer);
	});

	let text: string;
	let reason: string | null = null;
	let detail: string | null = null;
	let elapsed = "";
	let about: string | null = null;
	let announcement: string;

	// A turn that ended on a network error while offline (or just after a wake) is not a failure:
	// main (or the paired host running the tab) continues it once the connection is back, and this
	// is the only thing to say meanwhile.
	if (awaitingConnection !== null) {
		// A paired host's tab waits for the host's connection, not this computer's (turn-resume.ts).
		const waitText = waitHost ? t("chat.connectionWaitHost", { device: waitHost.name }) : t("chat.connectionWait");
		return (
			<div
				className="omp-status-turn flex flex-col gap-1.5 ps-(--sc-editorial-inset) pe-(--sc-editorial-edge) py-4 text-sc-md text-(--sc-text-muted)"
				data-connection-wait
			>
				<span aria-atomic="true" aria-live="polite" className="sr-only" role="status">
					{waitText}
				</span>
				<div className="flex flex-wrap items-center gap-x-2.5 gap-y-1">
					<WifiOff aria-hidden className="size-(--sc-icon-sm) shrink-0" />
					<span className="text-(--sc-text-secondary)">{waitText}</span>
				</div>
				<div className="flex flex-wrap items-center gap-2 ps-6">
					<Button
						onClick={() => {
							window.omp.resume
								.cancelWait(awaitingConnection)
								.catch((cause: unknown) =>
									toastError({ title: t("chat.connectionWaitCancelFailed"), error: cause }),
								);
						}}
						size="sm"
						variant="ghost"
					>
						{t("common.cancel")}
					</Button>
				</div>
			</div>
		);
	}
	// A relaunch continues this tab's interrupted work (main's turn-resume): one calm row, the only resume
	// indicator (no toast), with the Stop the old toast offered; the turn's own rows replace it once it starts.
	if (resuming) {
		const resumeText = t("chat.resuming");
		return (
			<div
				className="omp-status-turn flex flex-wrap items-center gap-x-2.5 gap-y-1 ps-(--sc-editorial-inset) pe-(--sc-editorial-edge) py-4 text-sc-md text-(--sc-text-muted)"
				data-resuming
			>
				<span aria-atomic="true" aria-live="polite" className="sr-only" role="status">
					{resumeText}
				</span>
				<History aria-hidden className="size-(--sc-icon-sm) shrink-0" />
				<span className="text-(--sc-text-secondary)">{resumeText}</span>
				<Button
					onClick={() => {
						window.omp.resume
							.stop(resuming)
							.catch((cause: unknown) => toastError({ title: t("chat.resumingStopFailed"), error: cause }));
					}}
					size="sm"
					variant="ghost"
				>
					{t("input.abort")}
				</Button>
			</div>
		);
	}
	// A cut-off turn that did not go on by itself (automatic continuation off, an omp that kept dying, continuing
	// failed): the person decides. Continue runs the continuation main would have run; Dismiss leaves it cut.
	if (cutOff && !retryInfo && !compactionInfo) {
		const cutText = t(`chat.cutOff.${cutOff.cutOff}`);
		const failed = (cause: unknown) => toastError({ title: t("chat.cutOff.failedAction"), error: cause });
		return (
			<div
				className="omp-status-turn flex flex-wrap items-center gap-x-2.5 gap-y-1 ps-(--sc-editorial-inset) pe-(--sc-editorial-edge) py-4 text-sc-md text-(--sc-text-muted)"
				data-cut-off={cutOff.cutOff}
			>
				<span aria-atomic="true" aria-live="polite" className="sr-only" role="status">
					{cutText}
				</span>
				<CirclePause aria-hidden className="size-(--sc-icon-sm) shrink-0" />
				<span className="text-(--sc-text-secondary)">{cutText}</span>
				<Button
					data-cut-off-continue
					onClick={() => {
						window.omp.resume.continueCut(cutOff.tabId).catch(failed);
					}}
					size="sm"
					variant="secondary"
				>
					{t("chat.cutOff.continue")}
				</Button>
				<Button
					onClick={() => {
						window.omp.resume.dismissCut(cutOff.tabId).catch(failed);
					}}
					size="sm"
					variant="ghost"
				>
					{t("chat.cutOff.dismiss")}
				</Button>
			</div>
		);
	}
	if (retryInfo) {
		const remainingSeconds = Math.max(0, Math.ceil((retryInfo.startedAt + retryInfo.delayMs - now) / 1000));
		text =
			remainingSeconds >= 60
				? t("chat.retry.scheduled", {
						attempt: retryInfo.attempt,
						maxAttempts: retryInfo.maxAttempts,
						time: formatClock(retryInfo.startedAt + retryInfo.delayMs),
					})
				: remainingSeconds > 0
					? t("chat.retry.pending", {
							attempt: retryInfo.attempt,
							maxAttempts: retryInfo.maxAttempts,
							seconds: remainingSeconds,
						})
					: t("chat.retry.inflight", { attempt: retryInfo.attempt, maxAttempts: retryInfo.maxAttempts });
		const cause = describeTurnError(retryInfo.errorMessage);
		reason = cause.kind === "unknown" ? null : t(cause.titleKey);
		detail = retryInfo.errorMessage || null;
		announcement = t("chat.retry.inflight", { attempt: retryInfo.attempt, maxAttempts: retryInfo.maxAttempts });
	} else if (compactionInfo?.cancelling) {
		text = t("chat.compaction.cancelling");
		announcement = text;
	} else if (compactionInfo) {
		const kind = compactionRunningKey(compactionInfo.action);
		const what = t(kind);
		elapsed = formatElapsed(compactingNow - compactionInfo.startedAt);
		text = elapsed ? what : `${what}…`;
		// Announced once: the ticking time stays out of the live region.
		announcement = `${what}…`;
		// A manual /compact (`compact`) and stock's automatic one (`context-full`, `remote`) are the same kind of pass.
		const last = compactionRuns.findLast(run => compactionRunningKey(run.action) === kind);
		about = [
			compactionInfo.reason === "manual" ? null : t("chat.compaction.detail.auto"),
			t("chat.compaction.detail.kept"),
			last
				? t("chat.compaction.detail.lastTook", { duration: formatDuration(last.endedAt - last.startedAt) })
				: null,
		]
			.filter(Boolean)
			.join(" ");
	} else if (awaitingModelSince != null) {
		if (attached) return null;
		// Keep the pending line in the same frame as the first live step.
		return (
			<div className={WORK_TURN_CLASS} data-awaiting-card>
				<span aria-atomic="true" aria-live="polite" className="sr-only" role="status">
					{t("chat.awaitingModel.announcement")}
				</span>
				<WorkFrame data-state="running">
					<WorkCardPending />
				</WorkFrame>
			</div>
		);
	} else {
		return null;
	}

	return (
		<div
			className="omp-status-turn flex flex-col gap-1.5 ps-(--sc-editorial-inset) pe-(--sc-editorial-edge) py-4 text-sc-md text-(--sc-text-muted)"
			data-compaction-status={compactionInfo && !retryInfo ? "" : undefined}
		>
			<span aria-atomic="true" aria-live="polite" className="sr-only" role="status">
				{announcement}
			</span>
			<div className="flex flex-wrap items-center gap-x-2.5 gap-y-1">
				<span aria-hidden className="flex size-(--sc-icon-sm) shrink-0 items-center justify-center">
					<Spinner size="sm" />
				</span>
				<span className="text-(--sc-text-secondary)">{text}</span>
				{elapsed ? (
					<span className="tabular-nums" data-compaction-elapsed>
						· {elapsed}
					</span>
				) : null}
				{about ? <SettingInfo label={t("chat.compaction.about")} text={about} /> : null}
				{reason ? <span>· {reason}</span> : null}
				{compactionInfo?.cancelling ? null : (
					<span className="flex items-center gap-1.5 text-sc-sm text-(--sc-text-subtle)">
						<Kbd shortcut="Esc" />
						{t("chat.interruptHint")}
					</span>
				)}
			</div>
			{detail ? (
				<div className="max-w-full truncate ps-6 text-sc-xs text-(--sc-text-subtle)" title={detail}>
					{detail}
				</div>
			) : null}
			{compactionInfo?.reason === "manual" && !retryInfo ? (
				<div className="flex flex-wrap items-center gap-2 ps-6">
					<Button
						disabled={compactionInfo.cancelling === true}
						onClick={() => void abortActiveTurn(rpc, tabId, "status-row")}
						size="sm"
						variant="ghost"
					>
						{t("common.cancel")}
					</Button>
				</div>
			) : null}
			{retryInfo ? (
				<div className="flex flex-wrap items-center gap-2 ps-6">
					<Button onClick={() => useUiStore.getState().openModelPicker()} size="sm" variant="secondary">
						{t("turnError.action.changeModel")}
					</Button>
					<Button onClick={() => void abortActiveTurn(rpc, tabId, "status-row")} size="sm" variant="ghost">
						{t("chat.status.stop")}
					</Button>
				</div>
			) : null}
		</div>
	);
}
