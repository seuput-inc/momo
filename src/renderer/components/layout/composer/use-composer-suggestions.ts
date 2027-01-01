import { useEffect } from "react";
import { type NextPromptView, useNextPrompt } from "../../../hooks/use-next-prompt";
import { NEXT_PROMPT_WIDGET } from "../../../lib/next-prompt";
import { useExtensionUiStore } from "../../../stores/extension-ui";
import { useNextPromptStore } from "../../../stores/next-prompt";

export interface ComposerSuggestions {
	view: NextPromptView;
	/** The session the suggestion memory is kept for. */
	key: string | undefined;
}

export function useComposerSuggestions({
	isStreaming,
	sessionFile,
	sessionId,
}: {
	isStreaming: boolean;
	sessionFile: string | null;
	sessionId: string | null;
}): ComposerSuggestions {
	const nextPromptLines = useExtensionUiStore(s => s.widgetPanels[NEXT_PROMPT_WIDGET]);
	const key = sessionFile || sessionId || undefined;
	const view = useNextPrompt();
	// The legacy widget feeds the memory only while the built-in is off: with it on, a recorded
	// widget would overwrite the built-in's entry.
	useEffect(() => {
		if (key && !view.builtin) useNextPromptStore.getState().recordWidget(key, nextPromptLines);
	}, [key, nextPromptLines, view.builtin]);
	useEffect(() => {
		if (isStreaming) useNextPromptStore.getState().clear(key);
	}, [isStreaming, key]);
	return { view, key };
}
