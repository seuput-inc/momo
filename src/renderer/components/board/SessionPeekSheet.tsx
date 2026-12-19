/**
 * A board card's peek (after Orca's agent preview dialog, stablyai/orca
 * `components/dashboard/terminal-preview/AgentTerminalDialog.tsx:122-180`, and its inline send,
 * `rows/DashboardAgentRowTrailingControls.tsx:80-103`, MIT; re-implemented): what the session did, read from its
 * journal on the computer that runs it (`useStoredTranscript`, read again whenever its run changes), and, for a tab of
 * this window, a line to write to it without leaving the board. A message goes as the composer's own does when its link
 * is up (stock `prompt`, `streamingBehavior: "steer"`: read at once while idle, at the next step while it works).
 * The live step stream of a session reaches only the window that shows it, so the peek reads the journal instead of
 * drawing `LiveStepPeek`.
 */
import { ExternalLink, Send } from "lucide-react";
import { type FormEvent, useState } from "react";
import { useShellMode } from "../../hooks/use-shell-mode";
import { useT } from "../../lib/i18n";
import type { TitleParts } from "../../lib/session-title";
import type { MessagesStore } from "../../stores/messages";
import { sessionRuntimeStore } from "../../stores/session-runtime-context";
import { ensureTabRuntime } from "../../stores/tab-runtime";
import { toast, toastError } from "../../stores/toast";
import { Button, EmptyState, Input, PanelErrorBoundary, Sheet } from "../common";
import { SubagentTranscript } from "../panels/SubagentTranscript";
import { useStoredTranscript } from "../panels/use-stored-transcript";
import type { BoardCard } from "./board-cards";

export function SessionPeekSheet({
	card,
	title,
	onOpen,
	onClose,
}: {
	title: TitleParts;
	onClose: () => void;
} & (
	| { card: BoardCard; onOpen: (card: BoardCard) => void }
	| { card: Pick<BoardCard, "sessionPath" | "device">; onOpen?: never }
)) {
	const t = useT();
	const phone = useShellMode() === "phone";
	const [draft, setDraft] = useState("");
	const [sending, setSending] = useState(false);
	const transcript = useStoredTranscript(
		card.sessionPath,
		card.device,
		onOpen ? `${card.run.signal?.labelKey}:${card.at}` : undefined,
	);
	const tab = onOpen ? card.tab : undefined;
	const send = async (event: FormEvent) => {
		event.preventDefault();
		const message = draft.trim();
		if (!tab || !message || sending) return;
		setSending(true);
		const runtime = ensureTabRuntime(tab.id);
		const messages = sessionRuntimeStore<MessagesStore>(tab.id, "messages");
		const pending = messages?.getState().noteOwnSend(message);
		try {
			const response = await runtime.command({
				type: "prompt",
				message,
				streamingBehavior: "steer",
			});
			if (!response.success) throw response;
			setDraft(current => (current === draft ? "" : current));
			toast({ variant: "success", message: t("board.peek.sent") });
			transcript.reload();
		} catch (error) {
			if (pending) messages?.getState().forgetOwnSend(pending);
			toastError({ title: t("board.peek.sendFailed"), error });
		} finally {
			setSending(false);
		}
	};
	return (
		<Sheet
			bodyClassName="flex min-h-0 flex-1 flex-col"
			footer={
				onOpen && (
					<div className="flex w-full flex-col gap-2">
						{tab ? (
							<form className="flex items-end gap-2" onSubmit={event => void send(event)}>
								<Input
									aria-label={t("board.peek.placeholder")}
									className="min-w-0 flex-1"
									data-board-send
									onChange={event => setDraft(event.target.value)}
									placeholder={t("board.peek.placeholder")}
									value={draft}
								/>
								<Button
									disabled={!draft.trim()}
									icon={<Send />}
									loading={sending}
									type="submit"
									variant="primary"
								>
									{t("board.peek.send")}
								</Button>
							</form>
						) : (
							<p className="text-sc-md text-(--sc-text-muted)">{t("board.peek.openToSend")}</p>
						)}
						<Button
							className="self-start"
							data-board-open
							icon={<ExternalLink />}
							onClick={() => onOpen(card)}
							variant="secondary"
						>
							{t("board.card.open")}
						</Button>
					</div>
				)
			}
			onClose={onClose}
			open
			placement={phone ? "full" : "right"}
			size="lg"
			title={title.title}
		>
			<div className="flex min-h-0 flex-1 flex-col" data-board-peek-sheet={card.sessionPath}>
				<PanelErrorBoundary>
					{!onOpen && !transcript.loading && !transcript.error && !transcript.messages.length ? (
						<EmptyState
							size="sm"
							title={t("bots.chats.noHistory")}
							actions={
								<Button size="sm" variant="secondary" onClick={transcript.reload}>
									{t("common.retry")}
								</Button>
							}
						/>
					) : (
						<SubagentTranscript live={false} transcript={transcript} />
					)}
				</PanelErrorBoundary>
			</div>
		</Sheet>
	);
}
