import type { IpcShownElsewhere, IpcSpawnTabResult } from "../../shared/ipc-types";
import { translate } from "../lib/i18n";
import { tabSessionKeys, useTabsStore } from "./tabs";
import { toast } from "./toast";
import { useUiStore } from "./ui";

/** Home may have been resolved on its host after the renderer requested it by bot id. */
export function showTabOpenRefusal(
	result: IpcSpawnTabResult,
	session: string | undefined,
	device: string | undefined,
	restore?: boolean,
): void {
	if (result.refusal === "bot-chat-occupied") {
		toast({ variant: "warning", message: translate("bots.launch.occupied") });
		return;
	}
	const sessionPath = result.sessionPath ?? session;
	if (result.refusal === "folder-missing" && sessionPath) {
		const folder = result.folder ?? "";
		if (restore)
			toast({
				variant: "error",
				title: translate("tabs.newFailed"),
				message: translate("missingFolder.restoreFailed", { folder }),
			});
		useUiStore
			.getState()
			.openMissingFolder({ sessionPath, device, folder, ...(result.saved ? { saved: result.saved } : {}) });
		return;
	}
	toast({
		variant: "error",
		title: translate("tabs.newFailed"),
		message: translate(result.refusal === "kind-mismatch" ? "tabs.kindMismatch" : "tabs.newFailed"),
	});
}

/** A paired host refused the open: which computer shows the session, when it says so, and another try. */
export function showOpenElsewhere({
	host: device,
	holder,
	sessionPath,
	kind,
}: Extract<IpcShownElsewhere, { host: string }>): void {
	toast({
		variant: holder ? "info" : "warning",
		message: holder ? translate("tabs.openElsewhere", { device: holder }) : translate("sidebar.openFailed"),
		action: sessionPath
			? {
					key: tabSessionKeys({ device, sessionPath })[0],
					label: translate("common.retry"),
					run: () => void useTabsStore.getState().openTab({ device, sessionPath, kind }),
				}
			: undefined,
	});
}
