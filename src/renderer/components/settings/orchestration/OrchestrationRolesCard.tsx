/**
 * Orchestration role assignments (`조율 Coordinator`, `워커 Worker`, `리뷰 Review`,
 * and collapsed optional `빠른 보조 Fast Helper`) across enabled registered accounts.
 */

import { UserPlus } from "lucide-react";
import { useState } from "react";
import { enabledAccounts, type RegisteredAccount } from "../../../../shared/accounts";
import type { AccountModelRef, OrchestrationConfig, OrchestrationRoleKey } from "../../../../shared/orchestration";
import { useT } from "../../../lib/i18n";
import { Banner, Button, Card, Collapse, DisclosureButton } from "../../common";
import { AccountModelSelect } from "../accounts/AccountModelSelect";
import { useSettingsNavigate } from "../settings-navigation";
import { RoleSpeedChoice } from "./RoleSpeedChoice";

export interface OrchestrationRolesCardProps {
	accounts: readonly RegisteredAccount[];
	config: OrchestrationConfig;
	saving?: boolean;
	onChangeRole: (role: OrchestrationRoleKey, ref: AccountModelRef | null) => Promise<void>;
}

const PRIMARY_ROLES: ReadonlyArray<{
	key: OrchestrationRoleKey;
	titleKey: string;
	descKey: string;
	allowEmpty: boolean;
}> = [
	{
		key: "defaultCoordinator",
		titleKey: "orchestration.role.coordinator.title",
		descKey: "orchestration.role.coordinator.desc",
		allowEmpty: false,
	},
	{
		key: "worker",
		titleKey: "orchestration.role.worker.title",
		descKey: "orchestration.role.worker.desc",
		allowEmpty: true,
	},
	{
		key: "review",
		titleKey: "orchestration.role.review.title",
		descKey: "orchestration.role.review.desc",
		allowEmpty: true,
	},
];

export function OrchestrationRolesCard({
	accounts,
	config,
	saving = false,
	onChangeRole,
}: OrchestrationRolesCardProps) {
	const t = useT();
	const navigate = useSettingsNavigate();
	const [extraOpen, setExtraOpen] = useState(Boolean(config.fastHelper));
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
		<div className="flex flex-col gap-3" data-orchestration-roles="true">
			<Card className="divide-y divide-(--sc-divider)" padding="none" radius="lg">
				{PRIMARY_ROLES.map(role => (
					<div
						className="flex flex-wrap items-center justify-between gap-3 px-3.5 py-3"
						data-orchestration-role={role.key}
						key={role.key}
					>
						<div className="min-w-0 flex-1 basis-56">
							<div className="text-sc-md font-medium text-(--sc-text)">{t(role.titleKey)}</div>
							<p className="mt-0.5 text-sc-xs break-keep text-(--sc-text-muted)">{t(role.descKey)}</p>
						</div>
						<div className="w-full shrink-0 sm:w-72">
							<AccountModelSelect
								accounts={activeAccounts}
								allowEmpty={role.allowEmpty}
								ariaLabel={t(role.titleKey)}
								disabled={saving}
								emptyLabel={t("orchestration.role.inheritCoordinator")}
								onChange={ref => void onChangeRole(role.key, ref)}
								placeholder={t("orchestration.role.chooseModel")}
								value={config[role.key] ?? null}
							/>
							<RoleSpeedChoice
								accounts={activeAccounts}
								disabled={saving}
								label={t(role.titleKey)}
								onChange={ref => void onChangeRole(role.key, ref)}
								value={config[role.key] ?? null}
							/>
						</div>
					</div>
				))}
			</Card>

			<div className="flex flex-col gap-2">
				<DisclosureButton
					className="self-start"
					data-orchestration-optional-roles-toggle
					inline
					onToggle={() => setExtraOpen(prev => !prev)}
					open={extraOpen}
				>
					{t("orchestration.role.optionalToggle")}
				</DisclosureButton>
				<Collapse open={extraOpen}>
					<Card padding="none" radius="lg">
						<div
							className="flex flex-wrap items-center justify-between gap-3 px-3.5 py-3"
							data-orchestration-role="fastHelper"
						>
							<div className="min-w-0 flex-1 basis-56">
								<div className="text-sc-md font-medium text-(--sc-text)">
									{t("orchestration.role.fastHelper.title")}
								</div>
								<p className="mt-0.5 text-sc-xs break-keep text-(--sc-text-muted)">
									{t("orchestration.role.fastHelper.desc")}
								</p>
							</div>
							<div className="w-full shrink-0 sm:w-72">
								<AccountModelSelect
									accounts={activeAccounts}
									allowEmpty
									ariaLabel={t("orchestration.role.fastHelper.title")}
									disabled={saving}
									emptyLabel={t("orchestration.role.inheritCoordinator")}
									onChange={ref => void onChangeRole("fastHelper", ref)}
									placeholder={t("orchestration.role.chooseModel")}
									value={config.fastHelper ?? null}
								/>
								<RoleSpeedChoice
									accounts={activeAccounts}
									disabled={saving}
									label={t("orchestration.role.fastHelper.title")}
									onChange={ref => void onChangeRole("fastHelper", ref)}
									value={config.fastHelper ?? null}
								/>
							</div>
						</div>
					</Card>
				</Collapse>
			</div>
		</div>
	);
}
