import { type RegisteredAccount, roleModelEffort } from "../../shared/accounts";
import type { AccountModelRef } from "../../shared/orchestration";
import { modelEffortOptions } from "./thinking-label";

/** The levels a role's model offers, when it offers a choice; empty otherwise. */
export function roleEffortOptions(accounts: readonly RegisteredAccount[], ref: AccountModelRef | null): string[] {
	if (!ref) return [];
	const levels = roleModelEffort(accounts, ref).model?.reasoningEfforts ?? [];
	return modelEffortOptions(levels, accounts.find(account => account.id === ref.accountId)?.kind !== "omp");
}
