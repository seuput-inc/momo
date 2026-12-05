import { AUTO_TITLE_EVOLVE_PREF, AUTO_TITLE_PREF } from "../../../../resources/gui-bridge/modes/auto-title-contracts";
import { useT } from "../../lib/i18n";
import { useMainPreference } from "./GeneralSection";
import { SettingsSwitchRow } from "./SettingsLayout";

export function AutoTitleRow() {
	const t = useT();
	const [enabled, setEnabled] = useMainPreference(AUTO_TITLE_PREF, true);
	const [evolve, setEvolve] = useMainPreference(AUTO_TITLE_EVOLVE_PREF, true);
	return (
		<>
			<SettingsSwitchRow
				checked={enabled}
				description={`${t("settings.gui.autoTitleDesc")} ${t("settings.gui.autoTitleCost")}`}
				id="setting-gui-autoTitle"
				label={t("settings.gui.autoTitle")}
				onCheckedChange={setEnabled}
			/>
			<div className="pl-4" data-auto-title-evolve="true">
				<SettingsSwitchRow
					checked={evolve}
					description={`${t("settings.gui.autoTitleEvolveDesc")} ${t("settings.gui.autoTitleEvolveCost")}`}
					disabled={!enabled}
					id="setting-gui-autoTitleEvolve"
					label={t("settings.gui.autoTitleEvolve")}
					onCheckedChange={setEvolve}
				/>
			</div>
		</>
	);
}
