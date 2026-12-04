import { isThinkingLevel } from "../../shared/rpc-types";

/** A level as the model picker names it; one Momo has no name for shows as the provider spells it. */
export function effortLabel(t: (key: string) => string, level: string): string {
	return level === "auto" || isThinkingLevel(level) ? t(`input.thinking.name.${level}`) : level;
}
