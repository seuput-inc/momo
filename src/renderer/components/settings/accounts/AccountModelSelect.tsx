/**
 * Shared Account + Model selector used by Orchestration role rows and fallback chains.
 *
 * Exclusively offers models from enabled registered accounts (`enabledAccounts`),
 * clearly disambiguating 1:N accounts of the same provider/CLI with `<optgroup>`.
 */

import { useMemo } from "react";
import {
	accountDisplayIdentity,
	enabledAccounts,
	findAccountModel,
	type RegisteredAccount,
} from "../../../../shared/accounts";
import { type AccountModelRef, accountModelRefKey } from "../../../../shared/orchestration";
import { useT } from "../../../lib/i18n";
import { Select } from "../../common";

export interface AccountModelSelectProps {
	accounts: readonly RegisteredAccount[];
	value: AccountModelRef | null | undefined;
	onChange: (next: AccountModelRef | null) => void;
	ariaLabel: string;
	placeholder: string;
	allowEmpty?: boolean;
	emptyLabel?: string;
	disabled?: boolean;
	excludeKeys?: ReadonlySet<string>;
	className?: string;
}

export function AccountModelSelect({
	accounts,
	value,
	onChange,
	ariaLabel,
	placeholder,
	allowEmpty = false,
	emptyLabel,
	disabled = false,
	excludeKeys,
	className,
}: AccountModelSelectProps) {
	const t = useT();
	const activeAccounts = useMemo(() => enabledAccounts(accounts), [accounts]);

	const { groups, lookup, totalOptions } = useMemo(() => {
		const map = new Map<string, AccountModelRef>();
		const grouped: Array<{ accountId: string; label: string; items: Array<{ key: string; label: string }> }> = [];
		let count = 0;
		for (const account of activeAccounts) {
			const label = accountDisplayIdentity(account, accounts, t);
			const items: Array<{ key: string; label: string }> = [];
			for (const model of account.cachedModels) {
				const ref: AccountModelRef = {
					accountId: account.id,
					modelId: model.id,
					subProvider: model.subProvider ?? null,
				};
				const key = accountModelRefKey(ref);
				if (excludeKeys?.has(key) && (!value || accountModelRefKey(value) !== key)) continue;
				map.set(key, ref);
				items.push({ key, label: `${label} · ${model.name || model.id}` });
				count += 1;
			}
			if (items.length > 0) {
				grouped.push({ accountId: account.id, label, items });
			}
		}
		return { groups: grouped, lookup: map, totalOptions: count };
	}, [accounts, activeAccounts, excludeKeys, value, t]);

	// A role saved on an Antigravity effort row (`gemini-4-neon-high`) shows as its family's option.
	const currentModel = value
		? findAccountModel(
				activeAccounts.find(account => account.id === value.accountId)?.cachedModels ?? [],
				value.modelId,
				value.subProvider,
			)
		: undefined;
	const currentKey = value
		? accountModelRefKey(
				currentModel
					? { accountId: value.accountId, modelId: currentModel.id, subProvider: currentModel.subProvider ?? null }
					: value,
			)
		: "";

	return (
		<Select
			aria-label={ariaLabel}
			className={className}
			controlSize="sm"
			disabled={disabled || (!allowEmpty && totalOptions === 0)}
			onChange={event => {
				const nextKey = event.target.value;
				if (!nextKey) {
					onChange(null);
					return;
				}
				const match = lookup.get(nextKey);
				if (match) onChange(match);
			}}
			value={currentKey}
		>
			{allowEmpty ? (
				<option value="">{emptyLabel ?? placeholder}</option>
			) : (
				!currentKey && (
					<option disabled value="">
						{placeholder}
					</option>
				)
			)}
			{groups.map(group => (
				<optgroup key={group.accountId} label={group.label}>
					{group.items.map(item => (
						<option key={item.key} value={item.key}>
							{item.label}
						</option>
					))}
				</optgroup>
			))}
		</Select>
	);
}
