/**
 * Settings › General › Conversation language: which language the agent
 * replies in (prefs `replyLanguage`, src/shared/reply-language.ts). Main pushes
 * a change to every open local session, effective from its next turn. A tab
 * on a paired host follows the host's own setting, as General's scope line says once (SettingsPage).
 */

import {
	isReplyLanguagePref,
	parseReplyLanguagePref,
	REPLY_LANGUAGE_CHOICES,
	REPLY_LANGUAGE_PREF,
	type ReplyLanguageChoice,
	type ReplyLanguagePref,
} from "../../../shared/reply-language";
import { useLang, useT } from "../../lib/i18n";
import { SettingsSelectRow } from "./SettingsLayout";
import { useAsyncRead, usePreference } from "./shared";

/** Locale key suffix per curated choice (`settings.gui.replyLanguage.<suffix>`). */
const CHOICE_KEYS: Record<ReplyLanguageChoice, string> = {
	Korean: "korean",
	English: "english",
	Japanese: "japanese",
	"Chinese (Simplified)": "chineseSimplified",
	"Chinese (Traditional)": "chineseTraditional",
	Spanish: "spanish",
	French: "french",
	German: "german",
	Portuguese: "portuguese",
	Vietnamese: "vietnamese",
};

/** The device language's name in the UI language; the subtag itself when the engine has none. */
function deviceLanguageLabel(tag: string, lang: string): string {
	try {
		return new Intl.DisplayNames([lang], { type: "language" }).of(tag) ?? tag;
	} catch {
		return tag;
	}
}

export function ReplyLanguageRow() {
	const t = useT();
	const { lang } = useLang();
	const [pref, setPref] = usePreference<ReplyLanguagePref, null>(REPLY_LANGUAGE_PREF, {
		initial: null,
		parse: parseReplyLanguagePref,
		fallback: "auto",
		loadErrorTitle: t("settings.gui.replyLanguageLoadFailed"),
	});
	const deviceTag = useAsyncRead(async () => (await window.omp.system.info()).deviceLanguage);
	const device = deviceTag ? deviceLanguageLabel(deviceTag, lang) : null;

	return (
		<SettingsSelectRow
			description={t("settings.gui.replyLanguageDesc")}
			disabled={pref === null}
			id="setting-gui-replyLanguage"
			label={t("settings.gui.replyLanguage")}
			onValueChange={next => {
				if (isReplyLanguagePref(next)) setPref(next);
			}}
			options={[
				{ value: "auto", label: [t("settings.gui.replyLanguage.auto"), device].filter(Boolean).join(" · ") },
				...REPLY_LANGUAGE_CHOICES.map(value => ({
					value,
					label: t(`settings.gui.replyLanguage.${CHOICE_KEYS[value]}`),
				})),
				{ value: "off", label: t("settings.gui.replyLanguage.off") },
			]}
			value={pref ?? "auto"}
		/>
	);
}
