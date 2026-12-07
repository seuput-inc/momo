/**
 * Handoff dialog: collects optional custom instructions, summarizes the session
 * via rpc.handoff, and forks into a new session carrying the handoff context.
 */

import { useEffect, useRef, useState } from "react";
import { hydrateSession, hydrateTabSession } from "../../hooks/use-rpc-events";
import { type InlineFailure, inlineFailure } from "../../lib/error-detail";
import { useT } from "../../lib/i18n";
import { abortActiveTurn, runManualMaintenance } from "../../lib/messages";
import { useTabRpc } from "../../lib/tab-rpc";
import { useForkHandoffStore } from "../../stores/fork-handoff";
import { useSessionStore } from "../../stores/session";
import { useRuntimeTabId } from "../../stores/session-runtime-context";
import { toast } from "../../stores/toast";
import { Banner, ErrorDetail, Modal, Spinner, TextArea } from "../common";
import { DialogFooterActions } from "./picker-shell";

export function HandoffDialog() {
	const tabRpc = useTabRpc();
	const originTabId = useRuntimeTabId();
	const sessionId = useSessionStore(s => s.sessionId);
	const t = useT();
	const open = useForkHandoffStore(s => s.handoffDialogOpen);
	const close = useForkHandoffStore(s => s.closeHandoffDialog);
	const isStreaming = useSessionStore(s => s.isStreaming);
	const messageCount = useSessionStore(s => s.messageCount);
	const sidecarReady = useSessionStore(s => s.status) === "ready";

	const [prepared, setPrepared] = useState<{ sessionId: string; savedPath?: string; forkAttempted?: boolean } | null>(
		null,
	);
	const [stage, setStage] = useState<"summary" | "fork">("summary");
	const [instructions, setInstructions] = useState("");
	const [running, setRunning] = useState(false);
	const [cancelling, setCancelling] = useState(false);
	const [error, setError] = useState<InlineFailure | null>(null);
	const textRef = useRef<HTMLTextAreaElement>(null);

	useEffect(() => {
		if (!open) return;
		setInstructions("");
		setRunning(false);
		setError(null);
		requestAnimationFrame(() => textRef.current?.focus());
	}, [open]);

	const requestClose = () => {
		if (!running) return close();
		if (stage !== "summary" || cancelling) return;
		setCancelling(true);
		void abortActiveTurn(tabRpc, originTabId, "handoff");
	};

	const blockedReason = isStreaming
		? t("handoff.blockedStreaming")
		: messageCount === 0
			? t("handoff.blockedEmpty")
			: null;
	const hydrate = () => (originTabId ? hydrateTabSession(originTabId) : hydrateSession());

	const submit = async () => {
		if (!sidecarReady || running || blockedReason !== null) return;
		setRunning(true);
		setCancelling(false);
		setError(null);
		try {
			let result = prepared?.sessionId === sessionId ? prepared : null;
			if (!result) {
				setStage("summary");
				const { response, cancelled } = await runManualMaintenance(
					"handoff",
					() => tabRpc.handoff(instructions.trim() || undefined),
					originTabId,
				);
				if (cancelled || (response.success && response.data == null)) {
					close();
					return void toast({ variant: "info", message: t("handoff.cancelled") });
				}
				if (!response.success) return setError(inlineFailure(response, t("handoff.failed")));
				result = { ...(response.data as { savedPath?: string }), sessionId };
				setPrepared(result);
			}
			if (result.forkAttempted) {
				const current = await tabRpc.getState();
				if (!current.success) return setError(inlineFailure(current, t("handoff.forkFailed")));
				if ((current.data as { sessionId?: string }).sessionId !== result.sessionId) {
					await hydrate();
					setPrepared(null);
					close();
					return void toast({ variant: "info", message: t("handoff.sessionChanged") });
				}
			}
			setPrepared({ ...result, forkAttempted: true });
			setStage("fork");
			const fork = await tabRpc.fork();
			if (!fork.success) return setError(inlineFailure(fork, t("handoff.forkFailed")));
			if ((fork.data as { cancelled?: boolean } | undefined)?.cancelled)
				return setError({ message: t("handoff.cancelled") });
			await hydrate();
			setPrepared(null);
			close();
			toast({
				variant: "success",
				title: t("handoff.successTitle"),
				message: result.savedPath ? t("handoff.successSaved", { path: result.savedPath }) : t("handoff.success"),
			});
		} catch (cause) {
			setError(inlineFailure(cause, t("handoff.failed")));
		} finally {
			setRunning(false);
		}
	};

	return (
		<Modal
			footer={
				<DialogFooterActions
					cancelProps={{ disabled: running && (stage !== "summary" || cancelling) }}
					onCancel={requestClose}
					submitLabel={t(prepared?.sessionId === sessionId ? "handoff.retryFork" : "handoff.start")}
					submitProps={{
						disabled: blockedReason !== null || !sidecarReady,
						disabledReason: blockedReason ?? (!sidecarReady ? t("sidecar.notResponding") : undefined),
						loading: running,
						onClick: () => void submit(),
					}}
				/>
			}
			onClose={requestClose}
			open={open}
			size="md"
			title={t("handoff.title")}
		>
			<div className="flex flex-col gap-3">
				<TextArea
					autoGrow
					disabled={running || prepared?.sessionId === sessionId}
					hint={t("handoff.instructionsHint")}
					label={t("handoff.instructionsLabel")}
					maxLength={2000}
					onChange={e => setInstructions(e.target.value)}
					placeholder={t("handoff.instructionsPlaceholder")}
					ref={textRef}
					rows={3}
					value={instructions}
				/>
				{blockedReason !== null && <Banner variant="warning">{blockedReason}</Banner>}
				{error !== null && (
					<Banner live variant="danger">
						{error.message}
						<ErrorDetail className="mt-0.5" error={error.cause} />
					</Banner>
				)}
				{running && (
					<Spinner
						label={t(
							cancelling
								? "chat.compaction.cancelling"
								: stage === "summary"
									? "handoff.generating"
									: "handoff.creating",
						)}
						size="sm"
					/>
				)}
			</div>
		</Modal>
	);
}
