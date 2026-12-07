import {
	MAX_PREVIEW_MEMORY_SAVER_HOURS,
	MIN_PREVIEW_MEMORY_SAVER_HOURS,
	PREVIEW_MEMORY_SAVER_HOURS_PREF,
	PREVIEW_MEMORY_SAVER_PREF,
	previewMemorySaverHours,
} from "../../../shared/preview-memory-saver";
import { useT } from "../../lib/i18n";
import { SettingsNumberRow, SettingsSwitchRow } from "./SettingsLayout";
import { useMainPreference, usePreference } from "./shared";

export function PreviewMemorySaverRows() {
	const t = useT();
	const [enabled, setEnabled] = useMainPreference(PREVIEW_MEMORY_SAVER_PREF, true);
	const [hours, setHours] = usePreference<number>(PREVIEW_MEMORY_SAVER_HOURS_PREF, {
		parse: previewMemorySaverHours,
		fallback: previewMemorySaverHours(undefined),
	});
	return (
		<>
			<SettingsSwitchRow
				checked={enabled}
				id="setting-gui-previewMemorySaver"
				label={t("settings.gui.previewMemorySaver")}
				onCheckedChange={setEnabled}
			/>
			{enabled && (
				<div className="pl-4" data-preview-memory-saver-hours="true">
					<SettingsNumberRow
						controlSize="md"
						id="setting-gui-previewMemorySaverHours"
						inputClassName=""
						inputProps={{ step: 1 }}
						label={t("settings.gui.previewMemorySaverHours")}
						max={MAX_PREVIEW_MEMORY_SAVER_HOURS}
						min={MIN_PREVIEW_MEMORY_SAVER_HOURS}
						onCommit={setHours}
						value={hours}
					/>
				</div>
			)}
		</>
	);
}
