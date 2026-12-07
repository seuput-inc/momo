import { useSyncExternalStore } from "react";
import {
	NEXT_PROMPT_INLINE_PREF,
	NEXT_PROMPT_PREF,
} from "../../../../resources/gui-bridge/modes/next-prompt-contracts";
import { useT } from "../../lib/i18n";
import { useSessionStore } from "../../stores/session";
import { SettingsSwitchRow } from "./SettingsLayout";
import { useMainPreference } from "./shared";

export function NextPromptRow() {
	const t = useT();
	const [suggestions, setSuggestions] = useMainPreference(NEXT_PROMPT_PREF, true);
	const [inline, setInline] = useMainPreference(NEXT_PROMPT_INLINE_PREF, true);
	const state = useSyncExternalStore(
		useSessionStore.subscribe,
		() => useSessionStore.getState().nextPrompt,
		() => null,
	);
	return (
		<>
			<SettingsSwitchRow
				checked={suggestions}
				description={[
					t("settings.gui.nextPromptSuggestionsDesc"),
					t("settings.gui.nextPromptCost"),
					state?.model && t("settings.gui.nextPromptModel", { model: state.model.model }),
				]
					.filter(Boolean)
					.join(" ")}
				footer={
					state?.legacyExtension && (
						<p className="mt-1 text-sc-md break-keep text-(--sc-text-muted)" data-next-prompt-legacy="true">
							{t("settings.gui.nextPromptLegacy")}
						</p>
					)
				}
				id="setting-gui-nextPromptSuggestions"
				label={t("settings.gui.nextPromptSuggestions")}
				onCheckedChange={setSuggestions}
			/>
			<div className="pl-4" data-next-prompt-inline="true">
				<SettingsSwitchRow
					checked={inline}
					disabled={!suggestions}
					id="setting-gui-nextPromptInline"
					label={t("settings.gui.nextPromptInline")}
					onCheckedChange={setInline}
				/>
			</div>
		</>
	);
}
