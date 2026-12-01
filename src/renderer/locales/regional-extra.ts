import type { REGIONAL_UI_LANGUAGES } from "../../shared/ui-language";

/** Momo-only keys in the regional dictionaries (Orca has no string for them), written by hand. */
export const regionalExtra: Record<(typeof REGIONAL_UI_LANGUAGES)[number], Record<string, string>> = {
	ja: { "settings.gui.languageSystem": "システム ({language})" },
	"zh-CN": { "settings.gui.languageSystem": "跟随系统（{language}）" },
	"zh-TW": { "settings.gui.languageSystem": "跟隨系統（{language}）" },
	de: { "settings.gui.languageSystem": "Systemsprache ({language})" },
	es: { "settings.gui.languageSystem": "Sistema ({language})" },
	fr: { "settings.gui.languageSystem": "Système ({language})" },
	"pt-BR": { "settings.gui.languageSystem": "Sistema ({language})" },
	ru: { "settings.gui.languageSystem": "Как в системе ({language})" },
	tr: { "settings.gui.languageSystem": "Sistem ({language})" },
};
