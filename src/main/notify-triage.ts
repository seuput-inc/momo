import { isQuietResult } from "../shared/bots";
import { botOfFolder } from "./bots";

export type AdmitNotification = (report: {
	digest: string;
	now: number;
	completion: boolean;
	hasTabWindow: boolean;
}) => Promise<"drop" | "deliver" | { judgeTimeoutMs: number }>;

export interface LastTurn {
	cwd?: string;
	reply?: string;
}

/**
 * A bot chat's turn that ended in `NO_REPLY` (src/shared/bots.ts): nothing for the owner, so nothing notifies.
 * shortcut: `reply` is the reply's first 4000 characters (`IpcTabRunOutcome.reply`), so a longer quiet reply still
 * notifies; keep its tail in the outcome if that shows up.
 */
export function quietBotTurn(turn: LastTurn | undefined): boolean {
	return Boolean(turn?.reply && botOfFolder(turn.cwd) && isQuietResult(turn.reply));
}
