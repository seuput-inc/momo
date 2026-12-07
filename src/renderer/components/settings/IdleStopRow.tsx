import { IDLE_STOP_MINUTE_CHOICES, IDLE_STOP_NEVER, IDLE_STOP_PREF, idleStopMinutes } from "../../../shared/idle-stop";
import { useT } from "../../lib/i18n";
import { SettingsSelectRow } from "./SettingsLayout";
import { usePreference } from "./shared";

export function IdleStopRow() {
	const t = useT();
	const [minutes, setMinutes] = usePreference<number, null>(IDLE_STOP_PREF, {
		initial: null,
		parse: idleStopMinutes,
		fallback: idleStopMinutes(undefined),
	});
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
		<SettingsSelectRow
			disabled={minutes === null}
			id="setting-gui-idleStop"
			label={t("settings.gui.idleStop")}
			onValueChange={raw => {
				const next = Number(raw);
				if (Number.isFinite(next)) setMinutes(next);
			}}
			options={choices.map(choice => ({ value: String(choice), label: label(choice) }))}
			value={String(minutes ?? idleStopMinutes(undefined))}
		/>
	);
}
