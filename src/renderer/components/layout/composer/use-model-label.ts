/** The toolbar and Run chip name the current selection without importing the picker fields or their slider. */
import type { ThinkingLevel } from "../../../../shared/rpc-types";
import { useT } from "../../../lib/i18n";
import { effortLabel } from "../../../lib/thinking-label";
import { useModelStore } from "../../../stores/model";
import { pickerEffort, pickerLevels, pickerNative } from "../../../stores/turn-selection";

export type ThinkingSelector = ThinkingLevel | "auto";

/** The selector the composer shows: what the user configured, else the effective level. */
export function useThinkingSelector(): ThinkingSelector {
	const picked = useModelStore(pickerEffort);
	const adjustable = useModelStore(s => pickerNative(s) && pickerLevels(s).length >= 2);
	return picked ?? (adjustable ? "auto" : "off");
}

/** The composer names the selection. The completed reply reports the effort the model used. */
export function useThinkingLabel() {
	const t = useT();
	const thinking = useThinkingSelector();
	const picked = useModelStore(pickerEffort);
	const available = useModelStore(pickerLevels);
	const nativeBackend = useModelStore(pickerNative);
	if (available.length === 0) return { name: t("input.thinking.name.off"), auto: false };
	// A provider CLI's lane with no level picked runs at its CLI's default, never "off" (see ThinkingLevelField).
	if (nativeBackend && available.length < 2 && !(picked && (available as readonly string[]).includes(picked)))
		return { name: t("input.thinking.name.default"), auto: false };
	return { name: effortLabel(t, thinking), auto: thinking === "auto" };
}

/** The speed tiers that are on: what the Run chip shows as a glyph and spells in its name. */
export function useSpeedState() {
	return {
		fast: useModelStore(s => s.fastModeEnabled),
		ultrafast: useModelStore(s => s.ultrafastEnabled),
		slow: useModelStore(s => s.slowModeEnabled),
	};
}
