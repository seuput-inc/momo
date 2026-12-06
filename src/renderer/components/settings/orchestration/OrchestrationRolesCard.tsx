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

import { useSettingsNavigate } from "../settings-navigation";
import { RoleModelPool } from "./RoleModelPool";

export interface OrchestrationRolesCardProps {
	accounts: readonly RegisteredAccount[];
	device?: string;
	config: OrchestrationConfig;
	saving?: boolean;
	onChangeRole: (role: OrchestrationRoleKey, ref: AccountModelRef[]) => Promise<void>;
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
					compactControl
					label={t(`orchestration.role.${role}.title`)}
					control={
						<RoleModelPool
							accounts={activeAccounts}
							config={config}
							role={role}
							device={device}
							disabled={saving}
							showSpeed
							onChange={models => void onChangeRole(role, models)}
						/>
					}
				/>
			))}
		</div>
	);
}
