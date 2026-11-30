/**
 * The page's words for Orca's run sentence (`src/shared/chat/tool-run-sentence.ts`): each category's clause, settled
 * and live, and how clauses join. English lowercases a clause after the first, as Orca does for the languages that
 * start a mid-sentence clause lowercase; Korean keeps it.
 */
import type { ToolRunCategory, ToolRunSentenceWords } from "../../../../shared/chat/tool-run-sentence";
import { uiLocale } from "../../../lib/format";

type Translate = (key: string, params?: Record<string, string | number>) => string;

/** Categories whose one-call clause is its own words in Orca's copy ("Used the browser", "Listed 1 directory"). */
const OWN_SINGULAR = new Set<ToolRunCategory>(["listFiles", "browser", "plan"]);

export function runSentenceWords(t: Translate): ToolRunSentenceWords {
	const english = uiLocale().toLowerCase().startsWith("en");
	return {
		clause: (category: ToolRunCategory, count: number, live: boolean) =>
			t(`chat.run.${category}.${live ? "live" : "done"}${count === 1 && OWN_SINGULAR.has(category) ? ".one" : ""}`, {
				count,
				plural: count === 1 ? "" : "s",
			}),
		pair: (first, second) => t("chat.run.pair", { first, second }),
		list: (leading, last) => t("chat.run.list", { leading: leading.join(", "), last }),
		continuation: english ? clause => `${clause.charAt(0).toLocaleLowerCase("en")}${clause.slice(1)}` : undefined,
	};
}

/** The unit words of Orca's chat durations in the page's language ("3m 5s", "3분 5초"). */
export function durationUnits(t: Translate): { s: string; m: string; h: string } {
	return { s: t("chat.duration.s"), m: t("chat.duration.m"), h: t("chat.duration.h") };
}
