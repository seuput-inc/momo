/**
 * Settings › Agent behavior › Smart automation: Stop idle agents after (prefs `idleStopMinutes`,
 * `shared/idle-stop.ts`): a quiet hidden session gives its omp back after this long, and its next message starts it
 * again. Main sends the window to the core at once (`memory-watch.ts` `policyChanged`). A hand-edited value outside the
 * choices stays selectable.
 *
 * After Orca's idle stop row, stablyai/orca `src/renderer/src/components/settings/chat/NativeChatIdleStopSetting.tsx`
 * at d75eb51c, MIT; re-implemented.
 */
import { Hourglass } from "lucide-react";
import { useEffect, useId, useState } from "react";
import { IDLE_STOP_MINUTE_CHOICES, IDLE_STOP_NEVER, IDLE_STOP_PREF, idleStopMinutes } from "../../../shared/idle-stop";
import { saveGuiPreference } from "../../lib/display-preferences";
import { useT } from "../../lib/i18n";
import { Select } from "../common";
import { SettingsRow } from "./SettingsLayout";

export function IdleStopRow() {
	const t = useT();
	const id = useId();
	const [minutes, setMinutes] = useState<number | null>(null);
	useEffect(() => {
		let live = true;
		void window.omp.prefs.get(IDLE_STOP_PREF).then(
			stored => {
				if (live) setMinutes(idleStopMinutes(stored));
			},
			() => {
				if (live) setMinutes(idleStopMinutes(undefined));
			},
		);
		return () => {
			live = false;
		};
	}, []);
	const label = (choice: number) =>
		choice === IDLE_STOP_NEVER
			? t("settings.gui.idleStop.never")
			: choice < 60
				? t("settings.gui.idleStop.minutes", { count: choice })
				: choice === 60
					? t("settings.gui.idleStop.hour")
					: t("settings.gui.idleStop.hours", { count: Math.round((choice / 60) * 10) / 10 });
	const choices =
		minutes === null || IDLE_STOP_MINUTE_CHOICES.includes(minutes)
			? IDLE_STOP_MINUTE_CHOICES
			: [minutes, ...IDLE_STOP_MINUTE_CHOICES];
	return (
		<SettingsRow
			control={
				<Select
					disabled={minutes === null}
					id={id}
					onChange={event => {
						const next = Number(event.target.value);
						if (Number.isFinite(next)) void saveGuiPreference(IDLE_STOP_PREF, next, () => setMinutes(next));
					}}
					options={choices.map(choice => ({ value: String(choice), label: label(choice) }))}
					value={String(minutes ?? idleStopMinutes(undefined))}
				/>
			}
			description={t("settings.gui.idleStopDesc")}
			htmlFor={id}
			icon={<Hourglass />}
			id="setting-gui-idleStop"
			label={t("settings.gui.idleStop")}
		/>
	);
}
