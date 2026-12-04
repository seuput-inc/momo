/** The role uses automatic effort unless it has a saved concrete selection. */

import { type RegisteredAccount, roleModelEffort } from "../../../../shared/accounts";
import type { AccountModelRef } from "../../../../shared/orchestration";
import { useT } from "../../../lib/i18n";
import { effortLabel } from "../../../lib/thinking-label";
import { Select } from "../../common";

/** The levels a role's model offers, when it offers a choice; empty otherwise. */
export function roleEffortOptions(accounts: readonly RegisteredAccount[], ref: AccountModelRef | null): string[] {
	if (!ref) return [];
	const levels = roleModelEffort(accounts, ref).model?.reasoningEfforts ?? [];
	const fixed = [...new Set(levels.filter(level => level !== "auto"))];
	return fixed.length > 1 ? ["auto", ...fixed] : [];
}

export function RoleEffortChoice({
	accounts,
	value,
	label,
	disabled,
	onChange,
}: {
	accounts: readonly RegisteredAccount[];
	value: AccountModelRef | null;
	label: string;
	disabled?: boolean;
	onChange: (next: AccountModelRef) => void;
}) {
	const t = useT();
	const options = roleEffortOptions(accounts, value);
	const { model, effort } = value ? roleModelEffort(accounts, value) : { model: undefined, effort: undefined };
	if (!value || !model || options.length === 0) return null;
	const current = effort && options.includes(effort) ? effort : "auto";
	return (
		<div className="mt-1.5">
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
		</div>
	);
}
