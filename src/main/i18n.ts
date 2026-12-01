import { app } from "electron";
import { fillText } from "../shared/fill-text";
import { type FullUiLanguage, fullUiLanguage, isUiLanguage, uiLanguageFromLocales } from "../shared/ui-language";
import type { EditLabels } from "./editable-context-menu";
import { MAIN_TEXT, type MainTextKey } from "./i18n-text";
import type { OmpFailure } from "./omp-runtime";
import { prefsFile } from "./prefs-store";

/** Main's strings and the shell's menu and tray are English and Korean: another UI language reads English here. */
export type MainLanguage = FullUiLanguage;

/** Main's language for the `language` pref's value: a UI language as chosen, else (`system`, unset) the system's. */
export function mainLanguageOf(preference: unknown): MainLanguage {
	return fullUiLanguage(
		isUiLanguage(preference)
			? preference
			: uiLanguageFromLocales([...app.getPreferredSystemLanguages(), app.getLocale()]),
	);
}

export function getMainLanguage(): MainLanguage {
	return mainLanguageOf(prefsFile("prefs").get("language"));
}

export function mainT(
	key: MainTextKey,
	language = getMainLanguage(),
	params?: Record<string, string | number>,
): string {
	return fillText(MAIN_TEXT[key][language], params);
}

/** The edit items' names, for the text-field context menu (the shell's Edit menu has the same words). */
export function editLabels(language = getMainLanguage()): EditLabels {
	return {
		undo: mainT("menu.undo", language),
		redo: mainT("menu.redo", language),
		cut: mainT("menu.cut", language),
		copy: mainT("menu.copy", language),
		paste: mainT("menu.paste", language),
		selectAll: mainT("menu.selectAll", language),
		addToDictionary: mainT("menu.addToDictionary", language),
		copyImage: mainT("menu.copyImage", language),
	};
}

/** User-facing text for why the system omp is unusable, in the UI language. */
export function ompFailureText(reason: OmpFailure, language = getMainLanguage()): string {
	switch (reason.kind) {
		case "not-found":
			return mainT("omp.notFound", language);
		case "override-missing":
			return mainT("omp.overrideMissing", language, { path: reason.path });
		case "cannot-run":
			return mainT("omp.cannotRun", language, { bin: reason.bin, detail: reason.detail });
		case "too-old":
			return mainT("omp.tooOld", language, { version: reason.version, minimum: reason.minimum });
		case "compiled":
			return mainT("omp.compiled", language, { bin: reason.bin });
		case "bun-too-old":
			return mainT("omp.bunTooOld", language, {
				bin: reason.bin,
				bun: reason.bun,
				bunVersion: reason.bunVersion,
				minimum: reason.minimum,
			});
	}
}
