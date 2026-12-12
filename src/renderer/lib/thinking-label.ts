import { isThinkingLevel, THINKING_LEVEL_VALUES, type ThinkingLevel } from "../../shared/rpc-types";

/** A level as the model picker names it; one Momo has no name for shows as the provider spells it. */
export function effortLabel(t: (key: string) => string, level: string): string {
	return level === "auto" || isThinkingLevel(level) ? t(`input.thinking.name.${level}`) : level;
}

/**
 * The levels a model picker offers: Auto (when there is a ladder to pick from) and the model's own efforts.
 * Off is never offered (the owner's call, #244): a lane already held at Off shows the picker's fallback instead.
 */
export function modelEffortOptions(
	available: readonly ThinkingLevel[],
	nativeBackend: boolean,
): Array<ThinkingLevel | "auto">;
export function modelEffortOptions(available: readonly string[], nativeBackend: boolean): string[];
export function modelEffortOptions(available: readonly string[], nativeBackend: boolean): string[] {
	const levels = [...new Set(available.filter(level => level && level !== "auto" && level !== "off"))];
	if (!nativeBackend) {
		// Preserve stock's ladder order without losing new levels reported by the host.
		const rank = (level: string) =>
			isThinkingLevel(level) ? THINKING_LEVEL_VALUES.indexOf(level) : THINKING_LEVEL_VALUES.length;
		levels.sort((a, b) => rank(a) - rank(b));
	}
	return levels.length >= 2 ? ["auto", ...levels] : levels;
}

/**
 * The option a picker shows as held. A level it no longer offers (Off) reads as Auto, else the model's first level,
 * so a lane saved at Off never shows an empty row; any other unoffered value (unset) holds nothing.
 */
export function heldEffort(options: readonly string[], held: string | undefined | null): string | null {
	if (held && options.includes(held)) return held;
	if (held !== "off") return null;
	return options.includes("auto") ? "auto" : (options[0] ?? null);
}
