import { RefreshCw } from "lucide-react";
import { canRequestMacPermission, MAC_PERMISSIONS } from "../../../shared/mac-permissions";
import { useMacPermissions } from "../../hooks/use-mac-permissions";
import { useT } from "../../lib/i18n";
import { toastError } from "../../stores/toast";
import { MacPermissionRequestButton } from "../chat/MacPermissionFix";
import { Badge, Banner, Button } from "../common";
import { SettingsRow, SettingsSection } from "./SettingsLayout";

export function MacPermissionRows({ device }: { device?: string }) {
	const t = useT();
	const view = useMacPermissions(device);
	if (view.status === null) return null;
	return (
		<SettingsSection
			title={t("macPermissions.instructions")}
			actions={
				<Button size="sm" variant="secondary" icon={<RefreshCw />} onClick={view.refresh}>
					{t("common.refresh")}
				</Button>
			}
		>
			{view.readFailed && <Banner variant="warning">{t("macPermissions.readFailed")}</Banner>}
			{MAC_PERMISSIONS.map(permission => {
				const granted = view.status?.[permission];
				const state = granted === true ? "allowed" : granted === false ? "missing" : "unknown";
				return (
					<SettingsRow
						key={permission}
						id={`setting-gui-macPermission-${permission}`}
						label={t(`macPermissions.${permission}`)}
						description={<span>{t(`macPermissions.${permission}Desc`)}</span>}
						badge={
							<Badge variant={granted ? "success" : granted === false ? "attention" : "muted"}>
								{t(`macPermissions.${state}`)}
							</Badge>
						}
						control={
							<div className="flex flex-wrap items-center gap-2">
								{!granted && canRequestMacPermission(permission) && (
									<MacPermissionRequestButton permission={permission} view={view} />
								)}
								<Button
									size="sm"
									variant="secondary"
									disabled={view.asking !== null}
									onClick={() =>
										view
											.request(permission, true)
											.catch(error => toastError({ title: t("macPermissions.openFailed"), error }))
									}
								>
									{t("macPermissions.openSettings")}
								</Button>
							</div>
						}
					/>
				);
			})}
		</SettingsSection>
	);
}
