import { create } from "zustand";

interface InlineQuestionsUi {
	selectedByTab: Record<string, string | null>;
	collapsedByTab: Record<string, boolean>;
	focusNonceByTab: Record<string, number>;
	loadFailedByTab: Record<string, boolean>;
	seenRevisionsByTab: Record<string, string[]>;
	/** True while the outer `SessionQuestionsCard` chunk failed to load. */
	chunkFailed: boolean;
}

export const useInlineQuestionsUi = create<InlineQuestionsUi>()(() => ({
	selectedByTab: {},
	collapsedByTab: {},
	focusNonceByTab: {},
	loadFailedByTab: {},
	seenRevisionsByTab: {},
	chunkFailed: false,
}));

export function selectInlineQuestion(tabId: string, key: string | null, focus = false): void {
	useInlineQuestionsUi.setState(s => ({
		selectedByTab: { ...s.selectedByTab, [tabId]: key },
		collapsedByTab: { ...s.collapsedByTab, [tabId]: false },
		...(focus ? { focusNonceByTab: { ...s.focusNonceByTab, [tabId]: (s.focusNonceByTab[tabId] ?? 0) + 1 } } : {}),
	}));
}

export function setInlineQuestionsChunkFailed(chunkFailed: boolean): void {
	useInlineQuestionsUi.setState({ chunkFailed });
}
