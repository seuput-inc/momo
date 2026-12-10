/**
 * A session's mail and the work it woke (#294): the coordinator's run that handles a worker's report — its tools, its
 * reasoning, often a bare `NO_REPLY` — folds into that mail's row instead of drawing a second "Worked for …" line under
 * every report. The mail row's header says the run is working or how many tools it used; opening the mail shows its
 * words and, under them, the run's own work card. Words the run said to the person stay their own rows.
 */
import { createContext, type ReactNode, useContext } from "react";
import { isSilentMailReceipt, MAIL_CUSTOM_TYPE } from "../../../../resources/gui-bridge/agent-control-contracts";
import type { AgentMessage } from "../../../shared/rpc-types";
import { resultDetails, resultText } from "../../lib/format";
import { readMailPrefix } from "../../lib/prompt-text";
import type { Row } from "./chat-stream-utils";

/** What a mail row shows of the work folded into it. */
export interface MailWork {
	/** The run's work card, drawn inside the opened mail. */
	card: ReactNode;
	/** The run still works. */
	live: boolean;
	/** Tool calls the finished run made. */
	tools: number;
	/** Steps of the finished run that failed. */
	failed: number;
	/** A step inside the card was asked for from outside (the work board): the mail opens to show it. */
	reveal: boolean;
}

const MailWorkContext = createContext<MailWork | null>(null);
export const MailWorkProvider = MailWorkContext.Provider;
export const useMailWork = () => useContext(MailWorkContext);

const str = (value: unknown) => (typeof value === "string" ? value : undefined);

/** The words `MailNote` draws for a mail row; empty when it draws nothing. */
export function mailNoteText(message: AgentMessage): string {
	const details = resultDetails(message);
	if (isSilentMailReceipt(details)) return "";
	const saved = str(details?.text);
	return saved ?? readMailPrefix(resultText(message))?.body ?? "";
}

/**
 * A session's mail row a wake's work folds into: one `MailNote` draws (the app's own mail — item changes, run results
 * — draws its own cards and keeps the work card under it).
 */
export function foldsMailWork(message: AgentMessage): boolean {
	if (message.role !== "custom" || message.customType !== MAIL_CUSTOM_TYPE || message.display === false) return false;
	const details = resultDetails(message);
	if (str(details?.from) === "momo") return false;
	return mailNoteText(message) !== "";
}

/**
 * Each mail row and the work row right under it, by row index: the run the mail woke (several mails delivered together
 * fold it into the last one, the row right above it). Compact detail only: full detail has no work card to fold. A
 * streaming row is folded too when it draws work (`streamingWork`; its words stay its own): the run's first step,
 * before it finalizes.
 */
export function mailWorkFolds(rows: readonly Row[], compact: boolean, streamingWork: boolean): Map<number, number> {
	const folds = new Map<number, number>();
	if (!compact) return folds;
	for (let index = 0; index + 1 < rows.length; index++) {
		const row = rows[index];
		const next = rows[index + 1];
		if (row?.kind !== "message") continue;
		if (next?.kind !== "process" && !(next?.kind === "streaming" && streamingWork)) continue;
		if (foldsMailWork(row.message)) folds.set(index, index + 1);
	}
	return folds;
}
