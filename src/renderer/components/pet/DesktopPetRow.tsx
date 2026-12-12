import { useEffect } from "react";
import { useT } from "../../lib/i18n";
import { Button } from "../common";
import { SettingsSwitchRow } from "../settings/SettingsLayout";
import { showDesktopPetSetting } from "../settings/settings-catalog";
import { useSpritePicker } from "./PetOverlay";
import { followPetPrefs, resetPetSprite, setPetEnabled, usePetPrefs } from "./pet-prefs";

export function DesktopPetRow() {
	const t = useT();
	const enabled = usePetPrefs(state => state.enabled);
	const sprite = usePetPrefs(state => state.sprite);
	const picker = useSpritePicker();
	useEffect(() => followPetPrefs(), []);
	if (!showDesktopPetSetting()) return null;
	return (
		<SettingsSwitchRow
			checked={enabled}
			description={t("settings.gui.desktopPetDesc")}
			footer={
				enabled ? (
					<div className="flex flex-wrap gap-2">
						<Button onClick={picker.open} size="sm">
							{t("pet.chooseSprite")}
						</Button>
						{sprite && (
							<Button onClick={() => void resetPetSprite()} size="sm" variant="ghost">
								{t("pet.useDefaultSprite")}
							</Button>
						)}
						{picker.input}
					</div>
				) : undefined
			}
			id="setting-gui-desktopPet"
			label={t("settings.gui.desktopPet")}
			onCheckedChange={next => void setPetEnabled(next)}
		/>
	);
}
