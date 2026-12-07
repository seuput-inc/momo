/** The role uses automatic effort unless it has a saved concrete selection. */

import { type RegisteredAccount, roleModelEffort } from "../../../../shared/accounts";
import type { AccountModelRef } from "../../../../shared/orchestration";
import { useT } from "../../../lib/i18n";
import { effortLabel, modelEffortOptions } from "../../../lib/thinking-label";
import { Select } from "../../common";

/** The levels a role's model offers, when it offers a choice; empty otherwise. */
export function roleEffortOptions(accounts: readonly RegisteredAccount[], ref: AccountModelRef | null): string[] {
	if (!ref) return [];
	const levels = roleModelEffort(accounts, ref).model?.reasoningEfforts ?? [];
	return modelEffortOptions(levels, accounts.find(account => account.id === ref.accountId)?.kind !== "omp");
}

/** Props shared by the per-role choices beside a role's model select. */
export interface RoleChoiceProps {
	accounts: readonly RegisteredAccount[];
	value: AccountModelRef | null;
	label: string;
	disabled?: boolean;
	onChange: (next: AccountModelRef) => void;
}

export function RoleEffortChoice({ accounts, value, label, disabled, onChange }: RoleChoiceProps) {
	const t = useT();
	const options = roleEffortOptions(accounts, value);
	const { model, effort } = value ? roleModelEffort(accounts, value) : { model: undefined, effort: undefined };
	if (!value || !model || options.length === 0) return null;
	const current = effort && options.includes(effort) ? effort : options.includes("auto") ? "auto" : "";
	return (
		<Select
			aria-label={`${label} · ${t("input.runSettings.thinking")}`}
			controlSize="sm"
			data-role-effort={current}
			disabled={disabled}
			onChange={event => onChange({ ...value, modelId: model.id, effort: event.target.value })}
			value={current}
		>
			{!current && (
				<option disabled value="">
					{t("input.thinking.name.default")}
				</option>
			)}
			{options.map(level => (
				<option key={level} value={level}>
					{effortLabel(t, level)}
				</option>
			))}
		</Select>
	);
}
