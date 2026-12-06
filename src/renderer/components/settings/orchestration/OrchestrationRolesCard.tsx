import { UserPlus } from "lucide-react";
import { enabledAccounts, type RegisteredAccount } from "../../../../shared/accounts";
import {
	type AccountModelRef,
	ORCHESTRATION_ROLES,
	type OrchestrationConfig,
	type OrchestrationRoleKey,
} from "../../../../shared/orchestration";
import { useT } from "../../../lib/i18n";
import { Banner, Button } from "../../common";
import { SettingRow } from "../../common/SettingRow";
import { AccountModelSelect } from "../accounts/AccountModelSelect";
import { useSettingsNavigate } from "../settings-navigation";
import { RoleEffortChoice } from "./RoleEffortChoice";
import { RoleSpeedChoice } from "./RoleSpeedChoice";

export interface OrchestrationRolesCardProps {
	accounts: readonly RegisteredAccount[];
	device?: string;
	config: OrchestrationConfig;
	saving?: boolean;
	onChangeRole: (role: OrchestrationRoleKey, ref: AccountModelRef | null) => Promise<void>;
}

export const ASSIGNABLE_ROLES = ORCHESTRATION_ROLES.filter(role => role !== "defaultCoordinator");

export function OrchestrationRolesCard({
	accounts,
	device,
	config,
	saving = false,
	onChangeRole,
}: OrchestrationRolesCardProps) {
	const t = useT();
	const navigate = useSettingsNavigate();
	const activeAccounts = enabledAccounts(accounts);

	if (activeAccounts.length === 0) {
		return (
			<Banner
				actions={
					<Button
						data-orchestration-connect-cta
						icon={<UserPlus />}
						onClick={() => navigate("accounts")}
						size="sm"
						variant="primary"
					>
						{t("accounts.connectCta")}
					</Button>
				}
				title={t("orchestration.noAccounts.title")}
				variant="info"
			>
				{t("orchestration.noAccounts.desc")}
			</Banner>
		);
	}

	return (
		<div data-orchestration-roles="true" className="divide-y divide-(--sc-line)">
			{ASSIGNABLE_ROLES.map(role => (
				<SettingRow
					key={role}
					className="py-1"
					label={t(`orchestration.role.${role}.title`)}
					control={
						<div data-orchestration-role={role}>
							<AccountModelSelect
								device={device}
								accounts={activeAccounts}
								ariaLabel={t(`orchestration.role.${role}.title`)}
								disabled={saving}
								inheritLabel={t("orchestration.role.inheritCoordinator")}
								onChange={ref => void onChangeRole(role, ref)}
								placeholder={t("orchestration.role.chooseModel")}
								value={config[role] ?? null}
							/>
							<RoleEffortChoice
								accounts={activeAccounts}
								disabled={saving}
								label={t(`orchestration.role.${role}.title`)}
								onChange={ref => void onChangeRole(role, ref)}
								value={config[role] ?? null}
							/>
							<RoleSpeedChoice
								accounts={activeAccounts}
								disabled={saving}
								label={t(`orchestration.role.${role}.title`)}
								onChange={ref => void onChangeRole(role, ref)}
								value={config[role] ?? null}
							/>
						</div>
					}
				/>
			))}
		</div>
	);
}
