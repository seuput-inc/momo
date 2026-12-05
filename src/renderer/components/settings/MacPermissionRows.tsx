import { useMacPermissions } from "../../hooks/use-mac-permissions";
import { useT } from "../../lib/i18n";
import { MacPermissionControl } from "../chat/MacPermissionFix";
import { SettingsRow } from "./SettingsLayout";

export function MacPermissionRows() {
	const t = useT();
	const view = useMacPermissions();
	if (!view.status) return null;
	return (
		<>
			<SettingsRow
				compactControl
				control={<MacPermissionControl permission="accessibility" view={view} />}
				description={t("macPermissions.accessibilityDesc")}
				id="setting-gui-macPermission-accessibility"
				label={t("macPermissions.accessibility")}
			/>
			<SettingsRow
				compactControl
				control={<MacPermissionControl permission="screen" view={view} />}
				description={t("macPermissions.screenDesc")}
				id="setting-gui-macPermission-screen"
				label={t("macPermissions.screen")}
			/>
		</>
	);
}
