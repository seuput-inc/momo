import { ChevronDown, Plus } from "lucide-react";
import { useMemo, useState } from "react";
import { enabledAccounts, type RegisteredAccount, roleModelEffort } from "../../../../shared/accounts";
import { type AccountModelRef, accountModelRefKey } from "../../../../shared/orchestration";
import { modelEffortOptions } from "../../../lib/thinking-label";
import { Button, IconButton, Modal } from "../../common";
import { ProviderModelList } from "../../dialogs/ProviderModelList";

export interface AccountModelSelectProps {
	accounts: readonly RegisteredAccount[];
	value: AccountModelRef | null | undefined;
	onChange: (next: AccountModelRef | null) => void;
	ariaLabel: string;
	placeholder: string;
	/** Present for a role that can inherit the coordinator. A fallback step always names a model. */
	inheritLabel?: string;
	useAutoEffort?: boolean;
	disabled?: boolean;
	excludeKeys?: ReadonlySet<string>;
	device?: string;
	/** The trigger is a compact + (an "add another" slot at the end of a row); `ariaLabel` is its name. */
	addIcon?: boolean;
}

export function AccountModelSelect({
	accounts,
	value,
	onChange,
	ariaLabel,
	placeholder,
	inheritLabel,
	useAutoEffort = Boolean(inheritLabel),
	disabled = false,
	excludeKeys,
	device,
	addIcon = false,
}: AccountModelSelectProps) {
	const [open, setOpen] = useState(false);
	const [accountChoices] = useState(() => new Map<string, string>());
	const activeAccounts = useMemo(() => {
		const enabled = enabledAccounts(accounts);
		if (!excludeKeys?.size) return enabled;
		return enabled.map(account => ({
			...account,
			cachedModels: account.cachedModels.filter(
				model =>
					!excludeKeys.has(
						accountModelRefKey({
							accountId: account.id,
							modelId: model.id,
							subProvider: model.subProvider,
						}),
					),
			),
		}));
	}, [accounts, excludeKeys]);
	const currentModel = value && roleModelEffort(accounts, value).model;
	const label = currentModel?.name || value?.modelId || inheritLabel || placeholder;
	const openPicker = () => {
		accountChoices.clear();
		setOpen(true);
	};
	return (
		<>
			{addIcon ? (
				<IconButton
					aria-haspopup="dialog"
					data-role-model={ariaLabel}
					disabled={disabled}
					icon={<Plus />}
					label={ariaLabel}
					size="sm"
					onClick={openPicker}
				/>
			) : (
				<Button
					aria-haspopup="dialog"
					aria-label={`${ariaLabel} · ${label}`}
					className="max-w-full"
					data-role-model={ariaLabel}
					disabled={disabled}
					size="sm"
					variant="secondary"
					onClick={openPicker}
				>
					<span className="truncate">{label}</span>
					<ChevronDown aria-hidden />
				</Button>
			)}
			{open && (
				<Modal
					open
					ariaLabel={ariaLabel}
					onClose={() => setOpen(false)}
					placement="top"
					bodyClassName="flex flex-col p-0"
					chromeless
					size="picker-compact"
				>
					<ProviderModelList
						open
						activeAccounts={activeAccounts}
						accountChoices={accountChoices}
						currentSelection={value}
						device={device}
						disabled={disabled}
						selectOption={async ({ account, model }) => {
							if (disabled) return false;
							const levels = modelEffortOptions(model.reasoningEfforts ?? [], account.kind !== "omp");
							const next = {
								accountId: account.id,
								modelId: model.id,
								subProvider: model.subProvider ?? null,
								...(useAutoEffort && levels.includes("auto") && { effort: "auto" }),
							};
							if (value?.accountId !== account.id || currentModel !== model) onChange(next);
							setOpen(false);
							return true;
						}}
						footer={
							inheritLabel && (
								<Button
									disabled={disabled}
									size="sm"
									variant="ghost"
									data-model-inherit
									onClick={() => {
										onChange(null);
										setOpen(false);
									}}
								>
									{inheritLabel}
								</Button>
							)
						}
					/>
				</Modal>
			)}
		</>
	);
}
