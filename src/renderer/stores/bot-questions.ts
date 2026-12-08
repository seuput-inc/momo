/**
 * Which bot question is open over each chat's composer (`BotQuestionsDock`): the item id of the card one question at
 * a time is answered in, or nothing while the questions sit folded in the one-line bar.
 */
import { create } from "zustand";

interface BotQuestionsUi {
	/** Per tab: the item whose question card is open; absent or null while folded. */
	openByTab: Record<string, string | null>;
	/** Per tab: moves each time a row asks the card to take the focus. */
	focusByTab: Record<string, number>;
}

export const useBotQuestionsUi = create<BotQuestionsUi>()(() => ({ openByTab: {}, focusByTab: {} }));

/** Opens `item`'s question over `tabId`'s composer and gives the card the focus. */
export function openBotQuestion(tabId: string, item: string): void {
	useBotQuestionsUi.setState(s => ({
		openByTab: { ...s.openByTab, [tabId]: item },
		focusByTab: { ...s.focusByTab, [tabId]: (s.focusByTab[tabId] ?? 0) + 1 },
	}));
}

/** Shows `item`'s question in the card already open (the stepper, the next one after an answer) or folds it (null). */
export function showBotQuestion(tabId: string, item: string | null): void {
	useBotQuestionsUi.setState(s =>
		s.openByTab[tabId] === item ? s : { openByTab: { ...s.openByTab, [tabId]: item } },
	);
}
