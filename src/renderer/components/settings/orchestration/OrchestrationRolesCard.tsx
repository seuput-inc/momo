import { UserPlus } from "lucide-react";
import { enabledAccounts, type RegisteredAccount } from "../../../../shared/accounts";
import {
	type AccountModelRef,
	ORCHESTRATION_ROLES,
	type OrchestrationConfig,
	type OrchestrationRoleKey,
} from "../../../../shared/orchestration";
import { useT } from "../../../lib/i18n";
import { Banner, Button, Card } from "../../common";
import { AccountModelSelect } from "../accounts/AccountModelSelect";
import { useSettingsNavigate } from "../settings-navigation";
import { RoleEffortChoice } from "./RoleEffortChoice";
import { RoleSpeedChoice } from "./RoleSpeedChoice";

export interface OrchestrationRolesCardProps {
	accounts: readonly RegisteredAccount[];
	config: OrchestrationConfig;
	saving?: boolean;
	onChangeRole: (role: OrchestrationRoleKey, ref: AccountModelRef | null) => Promise<void>;
}

export const ASSIGNABLE_ROLES = ORCHESTRATION_ROLES.filter(role => role !== "defaultCoordinator");

export function OrchestrationRolesCard({
	accounts,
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
		<Card data-orchestration-roles="true" className="divide-y divide-(--sc-divider)" padding="none" radius="lg">
			{ASSIGNABLE_ROLES.map(role => (
				<div
					className="flex flex-wrap items-center justify-between gap-3 px-3.5 py-3"
					data-orchestration-role={role}
					key={role}
				>
					<div className="min-w-0 flex-1 basis-56">
						<div className="text-sc-md font-medium text-(--sc-text)">{t(`orchestration.role.${role}.title`)}</div>
						<p className="mt-0.5 text-sc-xs break-keep text-(--sc-text-muted)">
							{t(`orchestration.role.${role}.desc`)}
						</p>
					</div>
					<div className="w-full shrink-0 sm:w-72">
						<AccountModelSelect
							accounts={activeAccounts}
							allowEmpty
							ariaLabel={t(`orchestration.role.${role}.title`)}
							disabled={saving}
							emptyLabel={t("orchestration.role.inheritCoordinator")}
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
				</div>
			))}
		</Card>
	);
}
