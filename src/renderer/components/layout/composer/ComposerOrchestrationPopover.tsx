import { type RefObject, useEffect } from "react";
import { useT } from "../../../lib/i18n";
import { showSettingsOf } from "../../../lib/settings-device";
import { useFocusedHost } from "../../../stores/remote";
import { useUiStore } from "../../../stores/ui";
import { Banner, Button, Popover, SkeletonRows } from "../../common";
import { HostOfflineNotice } from "../../remote/HostScope";

import { AccountTargetNotice, useAccountTarget } from "../../settings/accounts/account-target";
import { ASSIGNABLE_ROLES } from "../../settings/orchestration/OrchestrationRolesCard";
import { RoleModelPool } from "../../settings/orchestration/RoleModelPool";

export default function ComposerOrchestrationPopover({
	anchorRef,
	onClose,
}: {
	anchorRef: RefObject<HTMLButtonElement | null>;
	onClose(): void;
}) {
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
	return (
		<Popover
			open
			anchorRef={anchorRef}
			onClose={onClose}
			placement="top-start"
			ariaLabel={t("settings.section.orchestration")}
			className="flex w-[22rem] max-w-[calc(100vw-1rem)] max-h-[min(26rem,var(--sc-popover-room,70dvh))] flex-col gap-3 overflow-y-auto"
		>
			<div className="font-medium">
				{t("settings.section.orchestration")}
				{host && <span className="ml-2 text-sc-xs text-(--sc-text-muted)">{name}</span>}
			</div>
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
				<div className="flex flex-col gap-1.5">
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
			<Button className="self-start" size="sm" variant="ghost" onClick={() => void navigate("orchestration")}>
				{t("orchestration.allSettings")}
			</Button>
		</Popover>
	);
}
