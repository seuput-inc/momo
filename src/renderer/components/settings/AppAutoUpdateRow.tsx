/**
 * Settings › Updates & about › Momo: "Install updates automatically" (pref `appAutoUpdate`, default on; only a
 * stored `false` turns it off). On, a downloaded update installs and restarts by itself (main `app-auto-update.ts`:
 * at the next safe point with Continue interrupted work on, else at a quiet moment); off, it waits for "Restart &
 * install" or an approved quit. A copy that cannot replace itself (read-only location, App Translocation: install
 * mode `manual`) shows the switch off and says why.
 */
import { APP_AUTO_UPDATE_PREF } from "../../../shared/desktop-prefs";
import { useT } from "../../lib/i18n";
import { SettingsSwitchRow } from "./SettingsLayout";
import { useAsyncRead, useMainPreference } from "./shared";

export function AppAutoUpdateRow() {
	const t = useT();
	const [enabled, setEnabled] = useMainPreference(APP_AUTO_UPDATE_PREF, true);
	const mode = useAsyncRead(() => window.omp.updater.installMode());
	const unavailable = mode === "manual";
	return (
		<SettingsSwitchRow
			checked={enabled && !unavailable}
			description={unavailable ? t("updates.appAutoManual") : t("updates.appAutoDesc")}
			disabled={mode === undefined || unavailable}
			id="setting-gui-appAutoUpdate"
			label={t("updates.appAuto")}
			onCheckedChange={setEnabled}
			tipOnly={!unavailable}
		/>
	);
}
