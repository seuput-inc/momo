/** The role uses automatic effort unless it has a saved concrete selection. */

import { type RegisteredAccount, roleModelEffort } from "../../../../shared/accounts";
import type { AccountModelRef } from "../../../../shared/orchestration";
import { useT } from "../../../lib/i18n";
import { roleEffortOptions } from "../../../lib/role-effort";
import { effortLabel } from "../../../lib/thinking-label";
import { Select } from "../../common";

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
	const current = effort && options.includes(effort) ? effort : options[0];
	return (
		<Select
			aria-label={`${label} · ${t("input.runSettings.thinking")}`}
			controlSize="sm"
			data-role-effort={current}
			disabled={disabled}
			onChange={event => onChange({ ...value, modelId: model.id, effort: event.target.value })}
			value={current}
		>
			{options.map(level => (
				<option key={level} value={level}>
					{effortLabel(t, level)}
				</option>
			))}
		</Select>
	);
}
