import { create } from "zustand";

interface InlineQuestionsUi {
	/** Per tab: the QuestionRow.key currently active in the inline chat question card. */
	selectedByTab: Record<string, string | null>;
	/** Per tab: whether the user temporarily collapsed the inline chat question card. */
	collapsedByTab: Record<string, boolean>;
	select: (tabId: string, key: string | null) => void;
	setCollapsed: (tabId: string, collapsed: boolean) => void;
	clearTab: (tabId: string) => void;
}

export const useInlineQuestionsUi = create<InlineQuestionsUi>()(set => ({
	selectedByTab: {},
	collapsedByTab: {},
	select: (tabId, key) =>
		set(state => ({
			selectedByTab: { ...state.selectedByTab, [tabId]: key },
			collapsedByTab: { ...state.collapsedByTab, [tabId]: false },
		})),
	setCollapsed: (tabId, collapsed) =>
		set(state => ({
			collapsedByTab: { ...state.collapsedByTab, [tabId]: collapsed },
		})),
	clearTab: tabId =>
		set(state => {
			const selectedByTab = { ...state.selectedByTab };
			const collapsedByTab = { ...state.collapsedByTab };
			delete selectedByTab[tabId];
			delete collapsedByTab[tabId];
			return { selectedByTab, collapsedByTab };
		}),
}));

export function selectInlineQuestion(tabId: string, key: string | null): void {
	useInlineQuestionsUi.getState().select(tabId, key);
}

export function setInlineQuestionsCollapsed(tabId: string, collapsed: boolean): void {
	useInlineQuestionsUi.getState().setCollapsed(tabId, collapsed);
}
