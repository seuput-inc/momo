/** The model a bot's new chats run on (`Bot.runs`), as its group names it: the composer chip and the members list. */

import { useMemo } from "react";
import { ipcBackendDisplayName, ipcBackendProviderMarkId, ipcBackendsEqual } from "../../../../shared/account-channels";
import {
	type AccountModelDescriptor,
	enabledAccounts,
	findAccountModel,
	type RegisteredAccount,
} from "../../../../shared/accounts";
import type { Bot, BotRuns, Room } from "../../../../shared/bots";
import { effortLabel } from "../../../lib/thinking-label";
import { useAccountsStore } from "../../../stores/accounts";
import { chatModelLabel, modelRefOf, stockModelCompany } from "../../settings/providers/provider-marks";
import { shownReplyMode } from "./reply-modes";

/** An older Momo names the model alone, and none for a bot on its computer's default. */
export const runsOf = (bot: Bot | undefined): BotRuns | undefined =>
	bot?.runs ?? (bot?.model ? { modelId: bot.model } : undefined);

/** What a group is said to run on: its leader's model, else its first member's that has one. */
export function groupRuns(room: Pick<Room, "replyMode">, bots: readonly Bot[]): BotRuns | undefined {
	const lead = shownReplyMode(room.replyMode, bots);
	return runsOf(bots.find(bot => lead === `bot:${bot.id}`)) ?? bots.map(runsOf).find(Boolean);
}

/** The account and row of `accounts` that `runs` names; omp's rows are named `provider/id` or keep the two apart. */
export function runsRoute(
	accounts: readonly RegisteredAccount[],
	runs: BotRuns | undefined,
): { account: RegisteredAccount; model: AccountModelDescriptor } | undefined {
	if (!runs) return;
	for (const account of enabledAccounts(accounts)) {
		if (runs.backend && !ipcBackendsEqual(account.backend, runs.backend)) continue;
		const model =
			findAccountModel(account.cachedModels, runs.modelId, runs.subProvider) ??
			account.cachedModels.find(row => row.subProvider && `${row.subProvider}/${row.id}` === runs.modelId);
		if (model) return { account, model };
	}
}

/** The name, mark and level `runs` shows as; this computer's catalog spells the name when it has the model. */
export function useRunsLabel(runs: BotRuns | undefined, t: (key: string) => string) {
	const accounts = useAccountsStore(s => s.accounts);
	const model = useMemo(() => runsRoute(accounts, runs)?.model, [accounts, runs]);
	if (!runs) return;
	const ref = modelRefOf(runs.modelId);
	const provider = runs.subProvider ?? model?.subProvider ?? ref.provider;
	const mark = runs.backend && ipcBackendProviderMarkId(runs.backend);
	const label = chatModelLabel(stockModelCompany(mark || provider), model?.name || ref.id);
	return {
		name: label.name,
		mark:
			mark && runs.backend
				? { id: mark, name: ipcBackendDisplayName(runs.backend) }
				: { id: provider || label.provider, name: provider || label.provider },
		effort: runs.effort ? effortLabel(t, runs.effort) : undefined,
	};
}
