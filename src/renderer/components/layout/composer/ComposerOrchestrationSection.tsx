/**
 * The Run chip's Orchestration section (#253: the Workflow button folded into the Run chip): the role pools of the
 * session pane's host, edited as in Settings › Orchestration, effort included. One header line (glyph, title, host,
 * the link to every orchestration setting), then one line per role. Mounted while the Run popover is open, so it
 * reads the accounts and roles only then.
 */
import { ArrowUpRight, Workflow } from "lucide-react";
import { useEffect } from "react";
import { useT } from "../../../lib/i18n";
import { showSettingsOf } from "../../../lib/settings-device";
import { useFocusedHost } from "../../../stores/remote";
import { useUiStore } from "../../../stores/ui";
import { Banner, Button, IconButton, SkeletonRows } from "../../common";
import { HostOfflineNotice } from "../../remote/HostScope";

import { AccountTargetNotice, useAccountTarget } from "../../settings/accounts/account-target";
import { ASSIGNABLE_ROLES } from "../../settings/orchestration/OrchestrationRolesCard";
import { RoleModelPool } from "../../settings/orchestration/RoleModelPool";

export default function ComposerOrchestrationSection({ onClose }: { onClose(): void }) {
	const t = useT();
	const host = useFocusedHost();
	const device = host?.deviceId;
	const online = host?.online ?? true;
	const name = host?.name ?? t("remote.tab.unknownDevice");
	const { accountsStore, orchestrationStore } = useAccountTarget(device);
	const accounts = accountsStore();
	const roles = orchestrationStore();
	const { load: loadAccounts } = accounts;
	const { load: loadRoles } = roles;
	useEffect(() => {
		if (!online) return;
		void loadAccounts(true, true);
		void loadRoles(true);
	}, [loadAccounts, loadRoles, online]);
	async function navigate(section: "accounts" | "orchestration") {
		await showSettingsOf(device);
		onClose();
		useUiStore.getState().openSettings(section);
	}
	const error = accounts.error || roles.error;
	const retry = () => {
		void loadAccounts(true, true);
		void loadRoles(true);
	};
	const title = t("settings.section.orchestration");
	return (
		<section aria-label={title} className="-mx-3 border-t border-(--sc-line) px-3 pt-1.5" data-orchestration-section>
			<div className="flex min-w-0 items-center gap-2">
				<Workflow aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-muted)" />
				<span className="min-w-0 flex-1 truncate text-sc-sm font-medium">
					{title}
					{host && <span className="ml-1.5 text-sc-xs font-normal text-(--sc-text-muted)">{name}</span>}
				</span>
				<IconButton
					data-orchestration-settings
					icon={<ArrowUpRight />}
					label={t("orchestration.allSettings")}
					onClick={() => void navigate("orchestration")}
					size="sm"
				/>
			</div>
			<div className="pt-1">
				{!online ? (
					<HostOfflineNotice name={name} />
				) : device && (!window.omp.accountTarget || error) ? (
					<AccountTargetNotice error={error} name={name} retry={retry} />
				) : error ? (
					<Banner
						variant="danger"
						actions={
							<Button size="sm" onClick={retry}>
								{t("common.retry")}
							</Button>
						}
					>
						{error}
					</Banner>
				) : !accounts.loaded || !roles.loaded ? (
					<SkeletonRows label={t("orchestration.loading")} widths={[64, 52]} />
				) : accounts.accounts.some(account => account.enabled) ? (
					<div className="flex flex-col gap-1">
						{ASSIGNABLE_ROLES.map(role => (
							<div key={role} className="flex items-start justify-between gap-2">
								<span className="flex min-h-(--sc-button-sm) shrink-0 items-center text-sc-xs text-(--sc-text-muted)">
									{t(`orchestration.role.${role}.title`)}
								</span>
								<RoleModelPool
									accounts={accounts.accounts}
									config={roles.config}
									role={role}
									device={device}
									disabled={roles.saving}
									onChange={models => void roles.setRole(role, models)}
								/>
							</div>
						))}
					</div>
				) : (
					<Banner
						title={t("orchestration.noAccounts.title")}
						actions={
							<Button size="sm" onClick={() => void navigate("accounts")}>
								{t("accounts.connectCta")}
							</Button>
						}
					/>
				)}
			</div>
		</section>
	);
}
