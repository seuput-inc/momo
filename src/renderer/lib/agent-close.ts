import type { AgentCloseOutcome, AgentControlViewEvent } from "../../shared/agent-control";
import { type ComposerStore, hasComposerDraft } from "../stores/composer";
import { sessionRuntimeStore } from "../stores/session-runtime-context";
import { closeRefusal, useTabsStore, visibleTabIds } from "../stores/tabs";

/**
 * A close main made on its own (`AgentControlViewEvent.auto`: an opened session's work landed) is refused for a tab
 * the person is using: the one on screen, a pane of the split on screen, or one whose composer holds text. Main
 * checks the same facts, but the person may have switched to the tab since.
 */
function autoCloseHeld(tabId: string, shownTabIds: readonly string[]): boolean {
	if (shownTabIds.includes(tabId)) return true;
	const composer = sessionRuntimeStore<ComposerStore>(tabId, "composer");
	return !!composer && hasComposerDraft(composer.getState());
}

/**
 * An agent's close of a tab, answered with what came of it (`applyAgentView`). `here`: this window holds the tab.
 * Loaded on that close alone, outside the phone's first screen.
 */
export async function closeForAgent(
	{ tabId, auto, closeId, expectedTurn }: Omit<AgentControlViewEvent, "how">,
	here: boolean,
): Promise<void> {
	const get = useTabsStore.getState;
	const outcome: AgentCloseOutcome = !here
		? "not-here"
		: auto && autoCloseHeld(tabId, visibleTabIds(get()))
			? "in-use"
			: (closeRefusal(get(), tabId) ?? "closing");
	const answer = (final: AgentCloseOutcome) => {
		if (closeId !== undefined)
			void window.omp.tabs.answerAgentClose({ tabId, closeId, outcome: final }).catch(() => undefined);
	};
	if (expectedTurn !== undefined && outcome === "closing") {
		await get().closeTab(tabId, expectedTurn);
		answer(get().tabs.some(tab => tab.id === tabId) ? "in-use" : "closing");
	} else {
		answer(outcome);
		if (outcome === "closing" || (outcome === "unsaved-edits" && expectedTurn === undefined))
			await get().closeTab(tabId);
	}
}
