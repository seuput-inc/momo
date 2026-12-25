import { COMPUTER_USE_PERMISSIONS, type MacPermission } from "../../../shared/mac-permissions";
import { type MacPermissionsView, useMacPermissions } from "../../hooks/use-mac-permissions";
import { useT } from "../../lib/i18n";
import { useFocusedTabDevice } from "../../stores/remote";
import { useWorkspaceAccess } from "../../stores/session-runtime-context";
import { toastError } from "../../stores/toast";
import { Button } from "../common";

export function MacPermissionRequestButton({
	permission,
	view,
}: {
	permission: MacPermission;
	view: MacPermissionsView;
}) {
	const t = useT();
	return (
		<Button
			data-mac-permission={permission}
			data-mac-permission-state="missing"
			disabled={view.asking !== null}
			loading={view.asking === permission}
			onClick={() => {
				view.request(permission).catch((error: unknown) => {
					toastError({ title: t("macPermissions.requestFailed"), error });
				});
			}}
			size="sm"
			variant="secondary"
		>
			{t("macPermissions.allow")}
		</Button>
	);
}

/** Under a computer-use step that failed for a missing macOS permission. */
export function MacPermissionFix() {
	return useWorkspaceAccess() ? <LivePermissionFix /> : null;
}

function LivePermissionFix() {
	const t = useT();
	const device = useFocusedTabDevice();
	const view = useMacPermissions(device);
	// An older host does not say what it allows: its own settings are the way there.
	if (device !== undefined && view.status === undefined && view.readFailed) {
		return (
			<div className="text-sc-xs text-(--sc-text-muted)" data-mac-permission-fix="host">
				{t("macPermissions.otherComputer")}
			</div>
		);
	}
	if (!view.status) return null;
	const missing = COMPUTER_USE_PERMISSIONS.filter(permission => !view.status?.[permission]);
	if (missing.length === 0) {
		return (
			<div className="text-sc-xs text-(--sc-text-muted)" data-mac-permission-fix="granted">
				{t("macPermissions.fixDone")}
			</div>
		);
	}
	return (
		<div className="flex flex-col gap-1" data-mac-permission-fix="missing">
			<div className="text-sc-xs text-(--sc-text-muted)">{t("macPermissions.fixTitle")}</div>
			{missing.map(permission => (
				<div className="flex flex-wrap items-center gap-2 text-sc-sm" key={permission}>
					<span>{t(`macPermissions.${permission}`)}</span>
					<MacPermissionRequestButton permission={permission} view={view} />
				</div>
			))}
		</div>
	);
}
