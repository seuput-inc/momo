import { type RegisteredAccount, roleModelKey } from "../../../../shared/accounts";
import {
	type AccountModelRef,
	type OrchestrationConfig,
	type OrchestrationRoleKey,
	roleModels,
} from "../../../../shared/orchestration";
import { useT } from "../../../lib/i18n";
import { AccountModelSelect } from "../accounts/AccountModelSelect";
import { RoleEffortChoice } from "./RoleEffortChoice";
import { RoleSpeedChoice } from "./RoleSpeedChoice";

export function RoleModelPool({
	accounts,
	config,
	role,
	device,
	disabled,
	onChange,
	showSpeed,
}: {
	accounts: readonly RegisteredAccount[];
	config: OrchestrationConfig;
	role: Exclude<OrchestrationRoleKey, "defaultCoordinator">;
	device?: string;
	disabled?: boolean;
	showSpeed?: boolean;
	onChange: (models: AccountModelRef[]) => void;
}) {
	const t = useT();
	const label = t(`orchestration.role.${role}.title`);
	const models = roleModels(config, role);
	const keys = models.map(model => roleModelKey(accounts, model));
	return (
		<div className="flex flex-col items-start gap-1.5" data-orchestration-role={role}>
			{[...models, null].map((value, index) => {
				const add = !value && models.length > 0;
				const optionLabel = value && models.length > 1 ? `${label} · ${value.modelId}` : label;
				const replace = (next: AccountModelRef | null) => {
					const updated = [...models];
					updated.splice(index, 1, ...(next ? [next] : []));
					onChange(updated);
				};
				return (
					<div key={index === 0 ? "primary" : (keys[index] ?? "add")}>
						<AccountModelSelect
							device={device}
							useAutoEffort
							accounts={accounts}
							ariaLabel={add ? `${label} · ${t("orchestration.role.addModel")}` : label}
							disabled={disabled}
							excludeKeys={new Set(keys.filter((_, other) => index !== other))}
							inheritLabel={
								add
									? undefined
									: models.length > 1
										? t("providerCfg.form.modelRemove")
										: t("orchestration.role.inheritCoordinator")
							}
							placeholder={t(add ? "orchestration.role.addModel" : "orchestration.role.chooseModel")}
							onChange={replace}
							value={value}
						/>
						{value && (
							<>
								<RoleEffortChoice
									accounts={accounts}
									disabled={disabled}
									label={optionLabel}
									onChange={replace}
									value={value}
								/>
								{showSpeed && (
									<RoleSpeedChoice
										accounts={accounts}
										disabled={disabled}
										label={optionLabel}
										onChange={replace}
										value={value}
									/>
								)}
							</>
						)}
					</div>
				);
			})}
		</div>
	);
}
