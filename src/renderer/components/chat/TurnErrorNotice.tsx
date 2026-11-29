import { Ban, Clock, RotateCcw } from "lucide-react";
import { useMemo, useState } from "react";
import { quotaResetAt } from "../../../shared/quota-reset";
import type { ClaudeApiRoute } from "../../../shared/rpc-types";
import { hydrateSession, hydrateTabSession } from "../../hooks/use-rpc-events";
import { useUsageReports } from "../../hooks/use-usage-reports";
import { formatClock, formatSpan } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { describeTurnError, retryLastTurn, runManualMaintenance, type TurnErrorAction } from "../../lib/messages";
import { claudeApiKeyLabel } from "../../lib/model-provider-group";
import { useNowTick } from "../../lib/now-tick";
import { openExternal } from "../../lib/open-external";
import { useTabRpc } from "../../lib/tab-rpc";
import { useMessagesStore } from "../../stores/messages";
import { useModelStore } from "../../stores/model";
import { useSessionStore } from "../../stores/session";
import { sessionRuntime, useRuntimeTabId } from "../../stores/session-runtime-context";
import { useAwaitingConnection, useScheduledRetry } from "../../stores/tabs";
import { toast, toastError } from "../../stores/toast";
import { useUiStore } from "../../stores/ui";
import { Banner, Button, Collapse, CopyButton, DisclosureButton, LinkButton } from "../common";

const ACTION_LABEL_KEYS: Record<TurnErrorAction, string> = {
	retry: "turnError.action.retry",
	changeModel: "turnError.action.changeModel",
	openProviders: "turnError.action.openProviders",
	compact: "turnError.action.compact",
};

/**
 * How a failed or stopped assistant turn ends in the transcript. A user stop
 * is a neutral one-line "Stopped" note, never an error. Every other failure is
 * an inline danger card that says what happened and what to do, in the user's
 * language, with the recovery actions that fit (retry, change model, open
 * providers, compact context); the raw provider text stays behind a disclosure.
 * The session's latest failure says when main tries the turn again by itself
 * (turn-resume.ts: the backoff retry's countdown, or for a provider's limit
 * the time it is expected gone), with Retry now and Cancel; a limit nobody
 * waits for names when the provider's limit resets.
 */
export function TurnErrorNotice({
	errorMessage,
	stopReason,
	claudeRoute,
	timestamp,
}: {
	errorMessage?: string;
	stopReason?: string;
	claudeRoute?: ClaudeApiRoute;
	/** The failed message's timestamp: the reset time shows only on the session's latest turn. */
	timestamp?: string | number;
}) {
	const t = useT();
	const rpc = useTabRpc();
	const tabId = useRuntimeTabId();
	const awaitingConnection = useAwaitingConnection();
	const retrying = useSessionStore(state => state.retryInfo !== null);
	const [pending, setPending] = useState<TurnErrorAction | null>(null);
	const [detailOpen, setDetailOpen] = useState(false);
	const description = describeTurnError(errorMessage, stopReason);
	const keyName = useModelStore(state => state.providers.find(p => p.id === claudeRoute?.provider)?.name);
	const refusal = claudeRoute?.refusal;
	const classified = typeof refusal === "object" ? refusal : undefined;
	const refusalAction = classified?.kind === "transient" ? "chat.claudeApi.chooseModel" : "chat.claudeApi.choose";
	const title = refusal
		? t(`chat.claudeApi.refusal.${classified?.kind ?? refusal}`, {
				key:
					keyName?.trim() && keyName !== claudeRoute.provider
						? t("chat.claudeApi.namedKey", { key: keyName.trim() })
						: claudeApiKeyLabel(claudeRoute.provider, undefined, t),
			})
		: t(description.titleKey);
	// A run's messages stay live (uncommitted) until its terminal end, and stock's retry saga is one run:
	// its failed attempts are live messages, so both checks read the live tail before the committed one.
	const latest = useMessagesStore(
		state => timestamp !== undefined && (state.liveMessages.at(-1) ?? state.messages.at(-1))?.timestamp === timestamp,
	);
	// The turn went on after this failure without a new prompt (stock's auto-retry, Retry, the
	// connection wait's retry, a restore): the failure is history, not the turn's outcome.
	const retried = useMessagesStore(state => {
		if (timestamp === undefined) return false;
		let answeredSince = false;
		for (const list of [state.liveMessages, state.messages])
			for (let index = list.length - 1; index >= 0; index--) {
				const message = list[index];
				if (message?.timestamp === timestamp && message.role === "assistant") return answeredSince;
				if (message?.role === "user") answeredSince = false;
				else if (message?.role === "assistant") answeredSince = true;
			}
		return false;
	});
	// A plan limit the Credit use switch refused to pass is a provider's limit as well: same reset line, same wait.
	const quota = !refusal && (description.kind === "rateLimit" || description.kind === "creditsOff") && latest;
	const provider = useModelStore(state => state.model?.provider);
	// main's retry of this failed turn (turn-resume.ts): shown on the card of the latest failure only.
	const scheduled = useScheduledRetry();
	const retryArmed = scheduled !== null && latest;
	// Best effort, for a limit main does not wait for (Cancel, stock's retry off, an Autopilot run's own wait): without
	// a usage report the card keeps its plain guidance. The reset moves when another account frees up or a reset pass
	// is spent, so it follows the tab's live usage.
	const reports = useUsageReports(quota && !retryArmed);
	const resetAt = useMemo(
		() => (reports ? quotaResetAt(reports, provider, Date.now()) : undefined),
		[reports, provider],
	);
	const now = useNowTick((quota && resetAt !== undefined) || retryArmed);

	if (!refusal && description.kind === "aborted") {
		return (
			<p className="omp-turn-stopped omp-turn-quiet-pill mt-2">
				<Ban aria-hidden className="size-3.5 shrink-0" />
				{t("turnError.aborted.title")}
			</p>
		);
	}

	// Waiting for the connection is not a failure: the status row says so and main continues the turn.
	if (awaitingConnection !== null && latest) return null;
	// Nor is a failure stock's own auto-retry is still working on: the status row shows the attempt with its Stop.
	// A red card with "Try again" beside it reads as a dead turn while the retry is still on, and a Stop then ends it for good.
	if (retrying && latest) return null;

	if (retried) {
		return (
			<p className="omp-turn-retried omp-turn-quiet-pill mt-2" data-turn-retried>
				<RotateCcw aria-hidden className="size-3.5 shrink-0" />
				{t("turnError.retried", { title })}
			</p>
		);
	}

	const run = async (action: TurnErrorAction) => {
		if (action === "changeModel") {
			useUiStore.getState().openModelPicker();
			return;
		}
		if (action === "openProviders") {
			useUiStore.getState().openProviders();
			return;
		}
		setPending(action);
		try {
			if (action === "retry") {
				const onEmpty = () =>
					toast({ variant: "warning", title: t("palette.retryNothing"), message: t("palette.retryNothingDesc") });
				await retryLastTurn(onEmpty, rpc, tabId);
				return;
			}
			const { response, cancelled, skipped } = await runManualMaintenance("compact", () => rpc.compact(), tabId);
			if (skipped) return;
			if (cancelled) {
				toast({ variant: "info", message: t("command.compactCancelled") });
				return;
			}
			if (!response.success) throw new Error(response.error);
			await (tabId && sessionRuntime(tabId) ? hydrateTabSession(tabId) : hydrateSession());
			toast({ variant: "success", message: t("command.compactedTitle") });
		} catch (cause) {
			toastError({
				title: t(action === "retry" ? "turnError.retryFailed" : "modelPicker.compactFailed"),
				error: cause,
			});
		} finally {
			setPending(null);
		}
	};

	const showReset = quota && !retryArmed && resetAt !== undefined && resetAt > now;
	// "Retry now" stands in for "Try again" while main waits to retry on its own.
	const actions: readonly TurnErrorAction[] = refusal
		? ["changeModel"]
		: retryArmed
			? description.actions.filter(action => action !== "retry")
			: description.actions;
	const retrySeconds = scheduled ? Math.max(0, Math.ceil((scheduled.at - now) / 1000)) : 0;
	return (
		<Banner
			actions={[
				retryArmed ? (
					<Button
						data-scheduled-retry-now
						key="retry-now"
						loading={pending === "retry"}
						disabled={pending !== null && pending !== "retry"}
						onClick={() => void run("retry")}
						size="sm"
						variant="secondary"
					>
						{t("turnError.scheduled.now")}
					</Button>
				) : null,
				retryArmed && scheduled ? (
					<Button
						data-scheduled-retry-cancel
						disabled={pending !== null}
						key="retry-cancel"
						onClick={() =>
							void window.omp.resume
								.cancelWait(scheduled.tabId)
								.catch((cause: unknown) =>
									toastError({ title: t("chat.connectionWaitCancelFailed"), error: cause }),
								)
						}
						size="sm"
						variant="ghost"
					>
						{t("common.cancel")}
					</Button>
				) : null,
				...actions.map((action, index) => (
					<Button
						disabled={pending !== null && pending !== action}
						key={action}
						loading={pending === action}
						onClick={() => void run(action)}
						size="sm"
						variant={index === 0 && !retryArmed ? "secondary" : "ghost"}
					>
						{t(refusal ? refusalAction : ACTION_LABEL_KEYS[action])}
					</Button>
				)),
			]}
			className="omp-message-error mt-3 flex-wrap"
			data-claude-refusal={refusal ? true : undefined}
			title={title}
			variant="danger"
		>
			<p>
				{classified?.kind === "transient" &&
					`${t("chat.claudeApi.retryAfter", { seconds: classified.retryAfterSeconds })} `}
				{classified
					? t("chat.claudeApi.sharedLimit")
					: t(refusal ? "chat.claudeApi.sharedBalance" : description.guidanceKey)}
			</p>
			{classified?.kind === "monthly" && classified.resumesAt !== undefined && (
				<p>{t("chat.claudeApi.resumesAt", { time: formatClock(classified.resumesAt) })}</p>
			)}
			{classified?.kind === "console" && (
				<LinkButton onClick={() => openExternal("https://platform.claude.com/settings/spend-limits")}>
					{t("chat.claudeApi.consoleLimits")}
				</LinkButton>
			)}
			{retryArmed && scheduled?.limit ? (
				<p className="omp-scheduled-retry omp-error-meta-pill tabular-nums" data-limit-wait data-scheduled-retry>
					<Clock aria-hidden className="size-3 shrink-0" />
					{t("turnError.limitWait", {
						time: formatClock(scheduled.at),
						countdown: formatSpan(scheduled.at - now),
					})}
				</p>
			) : retryArmed && scheduled ? (
				<p className="omp-scheduled-retry omp-error-meta-pill tabular-nums" data-scheduled-retry>
					<Clock aria-hidden className="size-3 shrink-0" />
					{t("turnError.scheduled.countdown", {
						countdown: `${Math.floor(retrySeconds / 60)}:${String(retrySeconds % 60).padStart(2, "0")}`,
					})}
					<span className="text-(--sc-text-muted)">
						{" · "}
						{t("turnError.scheduled.attempt", { attempt: scheduled.attempt })}
					</span>
				</p>
			) : null}
			{showReset ? (
				<p className="omp-quota-reset omp-error-meta-pill tabular-nums" data-quota-reset>
					<Clock aria-hidden className="size-3 shrink-0" />
					{t("turnError.resume.resetsAt", {
						time: formatClock(resetAt),
						countdown: formatSpan(resetAt - now),
					})}
				</p>
			) : null}
			{description.detail ? (
				<div className="omp-message-error-detail mt-2">
					<DisclosureButton
						chevronClassName="size-(--sc-icon-sm) text-(--sc-text-subtle)"
						className="-ms-1 min-h-7 rounded-(--sc-radius-sm) px-1 text-sc-sm text-(--sc-text-muted) transition-colors duration-(--sc-duration-instant) hover:text-(--sc-text)"
						inline
						onToggle={() => setDetailOpen(open => !open)}
						open={detailOpen}
					>
						{t("turnError.details")}
					</DisclosureButton>
					<Collapse className="flow-root" open={detailOpen}>
						<div className="omp-error-detail-well mt-1.5">
							<pre className="max-h-40 min-w-0 flex-1 overflow-auto font-mono text-sc-xs break-words whitespace-pre-wrap text-(--sc-text-secondary)">
								{description.detail}
							</pre>
							<CopyButton className="shrink-0" label={t("common.copy")} text={description.detail} />
						</div>
					</Collapse>
				</div>
			) : null}
		</Banner>
	);
}
