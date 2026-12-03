/**
 * A role's speed tier under its model select: Standard plus the faster tiers Rust offers for that model on its
 * account (`AccountModelDescriptor.speedModes`, from `agent::speed::speed_support`). Nothing renders for a model
 * without a faster tier, and picking another model in the select starts it at Standard again.
 */

import { findAccountModel, type RegisteredAccount } from "../../../../shared/accounts";
import type { AccountModelRef, SpeedMode } from "../../../../shared/orchestration";
import { useT } from "../../../lib/i18n";
import { SegmentedChoice } from "../../common";

/** Standard plus the tiers the role's model offers; empty when it offers none. */
export function roleSpeedOptions(accounts: readonly RegisteredAccount[], ref: AccountModelRef | null): SpeedMode[] {
	if (!ref) return [];
	const account = accounts.find(candidate => candidate.id === ref.accountId);
	const model = account && findAccountModel(account.cachedModels, ref.modelId, ref.subProvider);
	const faster = (model?.speedModes ?? []).filter(mode => mode !== "standard");
	return faster.length > 0 ? ["standard", ...faster] : [];
}

export function RoleSpeedChoice({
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
	const options = roleSpeedOptions(accounts, value);
	if (!value || options.length === 0) return null;
	const current = value.speed && options.includes(value.speed) ? value.speed : "standard";
	return (
		<SegmentedChoice
			aria-label={`${label} · ${t("input.speed.label")}`}
			className="mt-1.5 w-full"
			disabled={disabled}
			fit="equal"
			onChange={speed => {
				const { speed: _previous, ...rest } = value;
				onChange(speed === "standard" ? rest : { ...rest, speed });
			}}
			optionAttr="data-role-speed-option"
			options={options.map(mode => ({ value: mode, label: t(`input.speed.name.${mode}`) }))}
			value={current}
		/>
	);
}
