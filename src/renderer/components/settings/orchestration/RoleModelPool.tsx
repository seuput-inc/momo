import { X } from "lucide-react";
import { type RegisteredAccount, roleModelKey } from "../../../../shared/accounts";
import {
	type AccountModelRef,
	type OrchestrationConfig,
	type OrchestrationRoleKey,
	roleModels,
} from "../../../../shared/orchestration";
import { useShellInput } from "../../../hooks/use-shell-mode";
import { cx } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { IconButton } from "../../common";
import { AccountModelSelect } from "../accounts/AccountModelSelect";
import { RoleEffortChoice } from "./RoleEffortChoice";
import { RoleSpeedChoice } from "./RoleSpeedChoice";
import { roleDisplayAccounts } from "./role-display";

export function RoleModelPool({
	accounts,
	config,
	role,
	device,
	disabled,
	onChange,
	showSpeed,
	align = "end",
}: {
	accounts: readonly RegisteredAccount[];
	config: OrchestrationConfig;
	role: Exclude<OrchestrationRoleKey, "defaultCoordinator">;
	device?: string;
	disabled?: boolean;
	showSpeed?: boolean;
	/** Which edge the model lines sit on: the trailing one beside a setting row's label, the leading one in a list. */
	align?: "start" | "end";
	onChange: (models: AccountModelRef[]) => void;
}) {
	const t = useT();
	// Touch icons draw at 32 px and reach 6 px beyond each edge, including across wrapped lines.
	const gap = useShellInput() === "touch" ? "gap-3 [--hit-gap-x:12px] [--hit-gap-y:12px]" : "gap-1";
	const label = t(`orchestration.role.${role}.title`);
	const models = roleModels(config, role);
	const keys = models.map(model => roleModelKey(accounts, model));
	const excluding = (index: number) => new Set(keys.filter((_, other) => index !== other));
	const update = (index: number, next: AccountModelRef | null) => {
		const updated = [...models];
		updated.splice(index, 1, ...(next ? [next] : []));
		onChange(updated);
	};
	const addSlot = (
		<AccountModelSelect
			addIcon
			device={device}
			useAutoEffort
			accounts={accounts}
			ariaLabel={`${label} · ${t("orchestration.role.addModel")}`}
			disabled={disabled}
			excludeKeys={excluding(models.length)}
			placeholder={t("orchestration.role.addModel")}
			onChange={next => next && update(models.length, next)}
			value={null}
		/>
	);
	// One line per model: [model ▾] [effort ▾] [speed] [×], the last one ending in [+]; it wraps only when narrow.
	return (
		<div
			className={cx("flex min-w-0 flex-col", gap, align === "start" ? "items-start" : "items-end")}
			data-orchestration-role={role}
		>
			{(models.length > 0 ? models : [null]).map((value, index) => {
				const displayAccounts = value ? roleDisplayAccounts(accounts, value) : accounts;
				const optionLabel = value && models.length > 1 ? `${label} · ${value.modelId}` : label;
				const replace = (next: AccountModelRef | null) => update(index, next);
				return (
					<div
						className={cx(
							"flex max-w-full flex-wrap items-center",
							gap,
							align === "start" ? "justify-start" : "justify-end",
						)}
						data-role-model-row={index}
						key={index === 0 ? "primary" : (keys[index] ?? index)}
					>
						<AccountModelSelect
							device={device}
							useAutoEffort
							accounts={displayAccounts}
							ariaLabel={label}
							disabled={disabled}
							excludeKeys={excluding(index)}
							inheritLabel={
								models.length > 1
									? t("providerCfg.form.modelRemove")
									: t("orchestration.role.inheritCoordinator")
							}
							placeholder={t("orchestration.role.chooseModel")}
							onChange={replace}
							value={value}
						/>
						{value && (
							<>
								<RoleEffortChoice
									accounts={displayAccounts}
									disabled={disabled}
									label={optionLabel}
									onChange={replace}
									value={value}
								/>
								{showSpeed && (
									<RoleSpeedChoice
										accounts={displayAccounts}
										disabled={disabled}
										label={optionLabel}
										onChange={replace}
										value={value}
									/>
								)}
								<IconButton
									data-role-model-remove
									disabled={disabled}
									icon={<X />}
									label={`${optionLabel} · ${t("providerCfg.form.modelRemove")}`}
									size="sm"
									onClick={() => replace(null)}
								/>
							</>
						)}
						{value && index === models.length - 1 && addSlot}
					</div>
				);
			})}
		</div>
	);
}
