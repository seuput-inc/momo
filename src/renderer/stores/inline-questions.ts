import { create } from "zustand";

interface InlineQuestionsUi {
	selectedByTab: Record<string, string | null>;
	collapsedByTab: Record<string, boolean>;
	focusNonceByTab: Record<string, number>;
	loadFailedByTab: Record<string, boolean>;
}

export const useInlineQuestionsUi = create<InlineQuestionsUi>()(() => ({
	selectedByTab: {},
	collapsedByTab: {},
	focusNonceByTab: {},
	loadFailedByTab: {},
}));

export function selectInlineQuestion(tabId: string, key: string | null, focus = false): void {
	useInlineQuestionsUi.setState(s => ({
		selectedByTab: { ...s.selectedByTab, [tabId]: key },
		collapsedByTab: { ...s.collapsedByTab, [tabId]: false },
		...(focus ? { focusNonceByTab: { ...s.focusNonceByTab, [tabId]: (s.focusNonceByTab[tabId] ?? 0) + 1 } } : {}),
	}));
}

export function setInlineQuestionsCollapsed(tabId: string, collapsed: boolean): void {
	useInlineQuestionsUi.setState(s => ({ collapsedByTab: { ...s.collapsedByTab, [tabId]: collapsed } }));
}

export function setInlineQuestionsLoadFailed(tabId: string, failed: boolean): void {
	useInlineQuestionsUi.setState(s =>
		(s.loadFailedByTab[tabId] ?? false) === failed
			? s
			: { loadFailedByTab: { ...s.loadFailedByTab, [tabId]: failed } },
	);
}

export function clearInlineQuestionFocus(tabId: string): void {
	useInlineQuestionsUi.setState(s =>
		(s.focusNonceByTab[tabId] ?? 0) === 0 ? s : { focusNonceByTab: { ...s.focusNonceByTab, [tabId]: 0 } },
	);
}
