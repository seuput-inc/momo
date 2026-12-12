/**
 * A role's speed tier beside its model select: one icon toggle per faster tier Rust offers for that model on its
 * account (`AccountModelDescriptor.speedModes`, from `agent::speed::speed_support`), the composer's own
 * (`SpeedToggles`). The tier that is on is pressed and pressing it again is Standard. Nothing renders for a model
 * without a faster tier, and picking another model in the select starts it at Standard again.
 */

import { findAccountModel, type RegisteredAccount } from "../../../../shared/accounts";
import type { AccountModelRef, SpeedMode } from "../../../../shared/orchestration";
import { SpeedToggles } from "../../layout/composer/ThinkingControl";
import type { RoleChoiceProps } from "./RoleEffortChoice";

/** Standard plus the tiers the role's model offers; empty when it offers none. */
export function roleSpeedOptions(accounts: readonly RegisteredAccount[], ref: AccountModelRef | null): SpeedMode[] {
	if (!ref) return [];
	const account = accounts.find(candidate => candidate.id === ref.accountId);
	const model = account && findAccountModel(account.cachedModels, ref.modelId, ref.subProvider);
	const faster = (model?.speedModes ?? []).filter(mode => mode !== "standard");
	return faster.length > 0 ? ["standard", ...faster] : [];
}

export function RoleSpeedChoice({ accounts, value, label, disabled, onChange }: RoleChoiceProps) {
	const options = roleSpeedOptions(accounts, value);
	if (!value || options.length === 0) return null;
	return (
		<SpeedToggles
			disabled={disabled}
			label={label}
			onChange={speed => {
				const { speed: _previous, ...rest } = value;
				onChange(speed === "standard" ? rest : { ...rest, speed });
			}}
			optionAttr="data-role-speed-option"
			options={options}
			value={value.speed && options.includes(value.speed) ? value.speed : "standard"}
		/>
	);
}
