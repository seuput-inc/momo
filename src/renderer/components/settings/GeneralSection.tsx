/**
 * Settings › General: language, conversation language and reply style;
 * the profile the agent addresses (name,
 * development experience); the window (how reply links open, window close,
 * sleep); the GitHub account; and, folded under Advanced, the side panel's default and edge, the
 * terminal shell and this device's network proxy. All of it is this device's.
 */

import { CLOSE_TO_TRAY_PREF, KEEP_AWAKE_WORKING_PREF, RESUME_INTERRUPTED_PREF } from "../../../shared/desktop-prefs";
import { isUiLanguage, UI_LANGUAGE_NAMES, UI_LANGUAGES } from "../../../shared/ui-language";
import { saveGuiPreference } from "../../lib/display-preferences";
import { useLang, useT } from "../../lib/i18n";
import { PLATFORM } from "../../lib/keymap";
import { useKeepAwake } from "../../stores/keep-awake";
import { migrateDefaultPanelTab, PANEL_TABS, type PanelSide, type PanelTab, useUiStore } from "../../stores/ui";
import { GithubAccountSection } from "./GithubAccountSection";
import { ProxyRow } from "./LaunchSettings";
import { OutputStyleRow } from "./OutputStyleRow";
import { PreviewHomePageRow, PreviewProfilesRow, PreviewSearchRow } from "./PreviewNavigationRows";
import { ProfileSection } from "./ProfileSection";
import { ReplyLanguageRow } from "./ReplyLanguageRow";
import {
	PrefSwitchRow,
	SettingsAdvanced,
	SettingsSection,
	SettingsSelectRow,
	SettingsSwitchRow,
} from "./SettingsLayout";
import { useMainPreference } from "./shared";
import { TerminalShellRow } from "./TerminalShellRow";

const PANEL_SIDES: readonly PanelSide[] = ["right", "left"];

function KeepAwakeWorkingRow() {
	const t = useT();
	const awake = useKeepAwake();
	// Keep the existing preference path on clients without the desktop state feed.
	const [enabled, setEnabled] = useMainPreference(KEEP_AWAKE_WORKING_PREF, true);
	return (
		<SettingsSwitchRow
			checked={awake?.workingEnabled ?? enabled}
			id="setting-gui-keepAwakeWorking"
			label={t("settings.gui.keepAwakeWorking")}
			onCheckedChange={setEnabled}
		/>
	);
}

export function GeneralSection() {
	const t = useT();
	const { lang, setLang } = useLang();
	const linkPreview = useUiStore(state => state.linkPreview);
	const panelTab = useUiStore(state => state.panelTab);
	const panelSide = useUiStore(state => state.panelSide);
	return (
		<>
			<SettingsSection title={t("settings.general.language")}>
				<SettingsSelectRow
					id="setting-gui-language"
					label={t("settings.gui.language")}
					onValueChange={next => {
						if (isUiLanguage(next)) setLang(next);
					}}
					options={UI_LANGUAGES.map(value => ({ value, label: UI_LANGUAGE_NAMES[value] }))}
					value={lang}
				/>
				<ReplyLanguageRow />
				<OutputStyleRow />
			</SettingsSection>
			<ProfileSection />
			<SettingsSection title={t("settings.general.window")}>
				<SettingsSwitchRow
					checked={linkPreview}
					id="setting-gui-linkPreview"
					label={t("settings.gui.linkPreview")}
					onCheckedChange={next =>
						void saveGuiPreference("linkPreview", next, () => useUiStore.setState({ linkPreview: next }))
					}
				/>
				<PreviewHomePageRow />
				<PreviewSearchRow />
				<PreviewProfilesRow />
				{PLATFORM === "windows" && (
					<PrefSwitchRow
						fallback
						id="setting-gui-closeToTray"
						label={t("settings.gui.closeToTray")}
						prefKey={CLOSE_TO_TRAY_PREF}
					/>
				)}
				<KeepAwakeWorkingRow />
				<PrefSwitchRow
					fallback
					id="setting-gui-resumeInterrupted"
					label={t("settings.gui.resumeInterrupted")}
					prefKey={RESUME_INTERRUPTED_PREF}
				/>
			</SettingsSection>
			<GithubAccountSection />
			<SettingsAdvanced>
				<SettingsSection title={t("settings.general.window")}>
					<SettingsSelectRow
						id="setting-gui-panelDefault"
						label={t("settings.gui.panelDefault")}
						onValueChange={value => {
							const next = value as PanelTab;
							void saveGuiPreference("defaultPanelTab", next, () => useUiStore.getState().setPanelTab(next));
						}}
						options={PANEL_TABS.map(value => ({ value, label: t(`panel.tabs.${value}`) }))}
						value={migrateDefaultPanelTab(panelTab)}
					/>
					<SettingsSelectRow
						id="setting-gui-panelSide"
						label={t("settings.gui.panelSide")}
						onValueChange={value => {
							const next: PanelSide = value === "left" ? "left" : "right";
							void saveGuiPreference("panelSide", next, () => useUiStore.setState({ panelSide: next }));
						}}
						options={PANEL_SIDES.map(value => ({ value, label: t(`settings.gui.panelSide.${value}`) }))}
						value={panelSide}
					/>
					<TerminalShellRow />
				</SettingsSection>
				<SettingsSection title={t("settings.general.network")}>
					<ProxyRow />
				</SettingsSection>
			</SettingsAdvanced>
		</>
	);
}
