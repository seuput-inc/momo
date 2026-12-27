import { UserPlus } from "lucide-react";
import { enabledAccounts, type RegisteredAccount } from "../../../../shared/accounts";
import {
	type AccountModelRef,
	ORCHESTRATION_ROLES,
	type OrchestrationConfig,
	type OrchestrationRoleKey,
	SESSION_ROLES,
} from "../../../../shared/orchestration";
import { useShellMode } from "../../../hooks/use-shell-mode";
import { cx } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { Banner, Button } from "../../common";
import { SettingRow } from "../../common/SettingRow";

import { useSettingsNavigate } from "../settings-navigation";
import { ROLE_STACK_GRID, RoleModelPool } from "./RoleModelPool";

export interface OrchestrationRolesCardProps {
	accounts: readonly RegisteredAccount[];
	device?: string;
	config: OrchestrationConfig;
	saving?: boolean;
	onChangeRole: (role: OrchestrationRoleKey, ref: AccountModelRef[]) => Promise<void>;
}

/** Run edits only pools used by a session. Settings also owns the home repo's curator. */
export const ASSIGNABLE_ROLES = SESSION_ROLES.filter(role => role !== "defaultCoordinator");
const POOL_ROLES = ORCHESTRATION_ROLES.filter(role => role !== "defaultCoordinator");

const rowId = (role: OrchestrationRoleKey) => `settings-orchestration-${role}`;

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
	// A phone has no room for a label beside the model line: each role is a block of its own, as in the Run sheet.
	const stacked = useShellMode() === "phone";

	if (activeAccounts.length === 0) {
		return (
			<Banner
				id={rowId("curator")}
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

	const pool = (role: (typeof POOL_ROLES)[number]) => (
		<RoleModelPool
			id={stacked ? rowId(role) : undefined}
			accounts={activeAccounts}
			className={stacked ? "py-2" : undefined}
			config={config}
			role={role}
			device={device}
			disabled={saving}
			key={role}
			stacked={stacked}
			onChange={models => void onChangeRole(role, models)}
		/>
	);
	if (stacked) {
		return (
			<div data-orchestration-roles="true" className={cx(ROLE_STACK_GRID, "divide-y divide-(--sc-line)")}>
				{POOL_ROLES.map(pool)}
			</div>
		);
	}
	return (
		<div data-orchestration-roles="true" className="divide-y divide-(--sc-line)">
			{POOL_ROLES.map(role => (
				<SettingRow
					key={role}
					id={rowId(role)}
					className="py-1"
					compactControl
					label={t(`orchestration.role.${role}.title`)}
					control={pool(role)}
				/>
			))}
		</div>
	);
}
