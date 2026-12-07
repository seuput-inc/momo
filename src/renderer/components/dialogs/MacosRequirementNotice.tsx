/** Notice shown once per required macOS version when an update needs a newer macOS. */

import { ArrowUpRight } from "lucide-react";
import { useEffect, useState } from "react";
import { useT } from "../../lib/i18n";
import { openExternal } from "../../lib/open-external";
import { useMachineSetupStore } from "../../stores/machine-setup";
import { useUpdaterStore } from "../../stores/updater";
import { webRuntime } from "../../web/runtime";
import { Modal } from "../common";
import { useFirstRunActive } from "../onboarding/FirstRunSlot";
import { DialogFooterActions } from "./picker-shell";

export const MACOS_REQUIREMENT_PREF = "macosRequirementSeen";
export const MACOS_UPDATE_GUIDE_URL = "https://support.apple.com/en-us/108382";

export function MacosRequirementNotice() {
	const t = useT();
	const requirement = useUpdaterStore(state =>
		state.status.state === "not-available" ? state.status.unsupportedSystem : undefined,
	);
	const firstRunActive = useFirstRunActive();
	const takeover = useMachineSetupStore(state => state.takeover);
	const [seen, setSeen] = useState<string | null | undefined>(undefined);
	const macos = requirement?.minimumMacOS;

	useEffect(() => {
		if (!macos || webRuntime() !== null) return;
		let live = true;
		window.omp.prefs
			.get(MACOS_REQUIREMENT_PREF)
			.then(value => live && setSeen(typeof value === "string" ? value : null))
			.catch(() => {});
		return () => {
			live = false;
		};
	}, [macos]);

	if (
		!requirement ||
		!macos ||
		seen === undefined ||
		seen === macos ||
		firstRunActive ||
		takeover ||
		webRuntime() !== null
	)
		return null;

	const close = () => {
		setSeen(macos);
		void window.omp.prefs.set(MACOS_REQUIREMENT_PREF, macos).catch(() => {});
	};

	return (
		<Modal
			footer={
				<DialogFooterActions
					cancelLabel={t("macosRequirement.dismiss")}
					onCancel={close}
					submitLabel={t("macosRequirement.guide")}
					submitProps={{
						"data-dialog-autofocus": "",
						onClick: () => {
							close();
							openExternal(MACOS_UPDATE_GUIDE_URL);
						},
						trailingIcon: <ArrowUpRight />,
					}}
				/>
			}
			onClose={close}
			open
			size="sm"
			title={t("macosRequirement.title", { macos })}
		>
			<div className="mb-2 text-sc-sm text-(--sc-text-muted)">
				{t("macosRequirement.description", { version: requirement.version, macos })}
			</div>
			<p className="text-sc-sm text-(--sc-text-muted)" data-macos-requirement={macos}>
				{t("macosRequirement.body", { macos })}
			</p>
		</Modal>
	);
}
