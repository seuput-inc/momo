/**
 * Settings › Agent behavior › Advanced › Smart automation, beside the dev server's Preview: Preview Memory Saver (prefs `previewMemorySaver`, on unless a stored `false`)
 * and, while it is on, how many awake hours a Preview tab may go unseen before its page is freed
 * (`previewMemorySaverHours`, whole hours 1..168, default 4; `shared/preview-memory-saver.ts`). Main applies both at
 * once (`index.ts` `onPrefChanged`); a freed tab loads again when it is shown.
 *
 * After Orca's Memory Saver rows, stablyai/orca `src/renderer/src/components/settings/browser/BrowserMemorySaverSetting.tsx`
 * at d75eb51c, MIT; re-implemented.
 */
import { Clock3, MemoryStick } from "lucide-react";
import { useEffect, useId, useState } from "react";
import {
	MAX_PREVIEW_MEMORY_SAVER_HOURS,
	MIN_PREVIEW_MEMORY_SAVER_HOURS,
	PREVIEW_MEMORY_SAVER_HOURS_PREF,
	PREVIEW_MEMORY_SAVER_PREF,
	previewMemorySaverHours,
} from "../../../shared/preview-memory-saver";
import { saveGuiPreference } from "../../lib/display-preferences";
import { useT } from "../../lib/i18n";
import { isImeKeyEvent } from "../../lib/ime";
import { Input } from "../common";
import { useMainPreference } from "./GeneralSection";
import { SettingsRow, SettingsSwitchRow } from "./SettingsLayout";

export function PreviewMemorySaverRows() {
	const t = useT();
	const hoursId = useId();
	const [enabled, setEnabled] = useMainPreference(PREVIEW_MEMORY_SAVER_PREF, true);
	const [hours, setHours] = useState(previewMemorySaverHours(undefined));
	const [draft, setDraft] = useState<string | null>(null);
	useEffect(() => {
		let live = true;
		void window.omp.prefs.get(PREVIEW_MEMORY_SAVER_HOURS_PREF).then(
			stored => {
				if (live) setHours(previewMemorySaverHours(stored));
			},
			() => undefined,
		);
		return () => {
			live = false;
		};
	}, []);
	/** The typed hours, kept within 1..168; an empty or unreadable entry puts the saved value back. */
	const commit = () => {
		const typed = draft === null || draft.trim() === "" ? Number.NaN : Number(draft);
		setDraft(null);
		if (!Number.isFinite(typed)) return;
		const next = previewMemorySaverHours(typed);
		if (next !== hours) void saveGuiPreference(PREVIEW_MEMORY_SAVER_HOURS_PREF, next, () => setHours(next));
	};
	return (
		<>
			<SettingsSwitchRow
				checked={enabled}
				description={t("settings.gui.previewMemorySaverDesc")}
				icon={<MemoryStick />}
				id="setting-gui-previewMemorySaver"
				label={t("settings.gui.previewMemorySaver")}
				onCheckedChange={setEnabled}
			/>
			{enabled && (
				<div className="pl-4" data-preview-memory-saver-hours="true">
					<SettingsRow
						control={
							<Input
								id={hoursId}
								max={MAX_PREVIEW_MEMORY_SAVER_HOURS}
								min={MIN_PREVIEW_MEMORY_SAVER_HOURS}
								onBlur={commit}
								onChange={event => setDraft(event.target.value)}
								onKeyDown={event => {
									if (isImeKeyEvent(event)) return;
									if (event.key === "Enter") event.currentTarget.blur();
								}}
								step={1}
								type="number"
								value={draft ?? String(hours)}
							/>
						}
						description={t("settings.gui.previewMemorySaverHoursDesc")}
						htmlFor={hoursId}
						icon={<Clock3 />}
						id="setting-gui-previewMemorySaverHours"
						label={t("settings.gui.previewMemorySaverHours")}
					/>
				</div>
			)}
		</>
	);
}
