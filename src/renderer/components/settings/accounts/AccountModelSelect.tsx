import { ChevronDown, Plus } from "lucide-react";
import { useMemo, useState } from "react";
import {
	type AccountModelDescriptor,
	accountModelKey,
	enabledAccounts,
	type RegisteredAccount,
	roleModelEffort,
} from "../../../../shared/accounts";
import type { AccountModelRef } from "../../../../shared/orchestration";
import { modelEffortOptions } from "../../../lib/thinking-label";
import { BackendMark } from "../../agent-backends/BackendMark";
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
	/** Lists only the models this returns true for. The held label still reads every model of `accounts`. */
	canPick?: (account: RegisteredAccount, model: AccountModelDescriptor) => boolean;
	device?: string;
	/** The trigger is a compact + (an "add another" slot at the end of a row); `ariaLabel` is its name. */
	addIcon?: boolean;
	/**
	 * The trigger fills its cell, its mark and name on the leading edge (a column of model lines that line up);
	 * `compact` also drops the chevron, where the column is narrow and the name needs the room. A name that is cut
	 * is whole in the trigger's `title`.
	 */
	fill?: boolean | "compact";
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
	canPick,
	device,
	addIcon = false,
	fill = false,
}: AccountModelSelectProps) {
	const [open, setOpen] = useState(false);
	const activeAccounts = useMemo(() => {
		// Run and Settings draw a trigger per slot. Only the open one needs to scan all models.
		if (!open) return [];
		const enabled = enabledAccounts(accounts);
		if (!excludeKeys?.size && !canPick) return enabled;
		return enabled.map(account => ({
			...account,
			cachedModels: account.cachedModels.filter(
				model => !excludeKeys?.has(accountModelKey(account, model)) && (canPick?.(account, model) ?? true),
			),
		}));
	}, [accounts, excludeKeys, canPick, open]);
	const currentModel = value && roleModelEffort(accounts, value).model;
	const label = currentModel?.name || value?.modelId || inheritLabel || placeholder;
	// The mark the model's row wears in the list this opens (`ProviderModelList`): its route's, else its account's.
	const account = value ? accounts.find(candidate => candidate.id === value.accountId) : undefined;
	const mark = account ? (
		<BackendMark
			backend={account.backend}
			subProvider={value?.subProvider ?? currentModel?.subProvider ?? currentModel?.provider}
			className="size-4"
		/>
	) : null;
	const openPicker = () => {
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
					className={fill ? "w-full min-w-0 justify-start! px-2!" : "max-w-full"}
					data-role-model={ariaLabel}
					disabled={disabled}
					size="sm"
					title={fill ? label : undefined}
					variant="secondary"
					onClick={openPicker}
				>
					{mark}
					<span className={fill ? "min-w-0 flex-1 truncate text-left" : "truncate"} data-role-model-name>
						{label}
					</span>
					{fill !== "compact" && <ChevronDown aria-hidden />}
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
						onClose={() => setOpen(false)}
						activeAccounts={activeAccounts}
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
