/**
 * Settings › General › Language: the interface's language (prefs `language`, device-local on a paired page:
 * shared/device-prefs.ts). System follows the OS language list and names what it resolves to now; every language is
 * listed in its own name and script, so someone stuck in a language they cannot read finds theirs (adapted from Orca's
 * AppearanceLanguageSetting). A pick switches every string once its dictionary has loaded (lib/i18n.tsx).
 */

import { Languages } from "lucide-react";
import { useId } from "react";
import {
	isUiLanguagePreference,
	UI_LANGUAGE_NAMES,
	UI_LANGUAGE_SYSTEM,
	UI_LANGUAGES,
} from "../../../shared/ui-language";
import { systemLanguage, useLang, useT } from "../../lib/i18n";
import { Select, type SelectOption } from "../common";
import { SettingsRow } from "./SettingsLayout";

export function languageOptions(t: ReturnType<typeof useT>): SelectOption[] {
	return [
		{
			value: UI_LANGUAGE_SYSTEM,
			label: t("settings.gui.languageSystem", { language: UI_LANGUAGE_NAMES[systemLanguage()] }),
		},
		...UI_LANGUAGES.map(value => ({ value, label: UI_LANGUAGE_NAMES[value], lang: value })),
	];
}

export function UiLanguageRow() {
	const t = useT();
	const { preference, setLang } = useLang();
	const id = useId();
	return (
		<SettingsRow
			control={
				<Select
					id={id}
					onChange={event => {
						if (isUiLanguagePreference(event.target.value)) setLang(event.target.value);
					}}
					options={languageOptions(t)}
					value={preference}
				/>
			}
			htmlFor={id}
			icon={<Languages />}
			id="setting-gui-language"
			label={t("settings.gui.language")}
		/>
	);
}
