import { isThinkingLevel, THINKING_LEVEL_VALUES, type ThinkingLevel } from "../../shared/rpc-types";

/** A level as the model picker names it; one Momo has no name for shows as the provider spells it. */
export function effortLabel(t: (key: string) => string, level: string): string {
	return level === "auto" || isThinkingLevel(level) ? t(`input.thinking.name.${level}`) : level;
}

/** Stock offers Off separately. A standalone provider reports its entire ladder, including Off when supported. */
export function modelEffortOptions(
	available: readonly ThinkingLevel[],
	nativeBackend: boolean,
): Array<ThinkingLevel | "auto">;
export function modelEffortOptions(available: readonly string[], nativeBackend: boolean): string[];
export function modelEffortOptions(available: readonly string[], nativeBackend: boolean): string[] {
	if (!available.length) return [];
	if (!nativeBackend) {
		const ladder = THINKING_LEVEL_VALUES.filter(level => level !== "off" && available.includes(level));
		return ladder.length >= 2 ? ["off", "auto", ...ladder] : ["off", ...ladder];
	}
	const levels = [...new Set(available.filter(level => level && level !== "auto"))];
	return levels.length >= 2 ? ["auto", ...levels] : levels;
}
