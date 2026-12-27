import { useBackgroundJobs } from "../../../hooks/use-background-jobs";
import { useOpenedChildren } from "../../../hooks/use-opened-children";
import { usePanelHoldsWork } from "../../../hooks/use-panel-holds-work";
import { useSchedulesOf } from "../../../hooks/use-schedules";
import { useTabPollKey } from "../../../hooks/use-tab-poll";
import { useSessionStore } from "../../../stores/session";
import { useRuntimeTabId } from "../../../stores/session-runtime-context";
import { useSubagentsStore } from "../../../stores/subagents";
import { useTabsStore } from "../../../stores/tabs";
import { sessionRoutines } from "./session-routines";

/** Subagent statuses that are doing work; `idle`/`parked` agents wait for a follow-up. */
const WORKING_STATUSES: Record<string, true> = { started: true, running: true, pending: true };
const WAITING_STATUSES: Record<string, true> = { idle: true, parked: true };

/** Keep the tab feeds live while the dock is still empty. Only the row itself loads on demand. */
export function useIslandActivity() {
	const runtimeTabId = useRuntimeTabId();
	const activeTabId = useTabsStore(state => state.activeTabId);
	const tabId = runtimeTabId ?? activeTabId;
	const workingNow = useSubagentsStore(state => {
		let count = 0;
		for (const agent of state.subagents.values()) if (WORKING_STATUSES[agent.status]) count++;
		return count;
	});
	const waitingNow = useSubagentsStore(state => {
		let count = 0;
		for (const agent of state.subagents.values()) if (WAITING_STATUSES[agent.status]) count++;
		return count;
	});
	const shellsNow = useBackgroundJobs().length;
	const opened = useOpenedChildren(tabId);
	const device = useTabsStore(state => state.tabs.find(tab => tab.id === tabId)?.device);
	const sessionFile = useSessionStore(state => state.sessionFile);
	const routinesNow = sessionRoutines(useSchedulesOf(device, !!sessionFile), sessionFile);
	// Stock's own word that work goes on behind the ended turn, the composer cue's source (ComposerLive.tsx).
	const pollTab = useTabPollKey();
	const settling = useTabsStore(state => state.tabs.some(tab => tab.id === pollTab && tab.settling === true));
	const listed = workingNow + waitingNow + shellsNow + opened.counts.running + opened.counts.waiting;
	// Only sessions at work or waiting: a finished one folds away like a finished subagent.
	const now = {
		working: workingNow,
		waiting: waitingNow,
		shells: shellsNow,
		running: opened.counts.running,
		needYou: opened.counts.waiting,
		unlisted: settling && listed === 0,
		routines: routinesNow,
	};
	// While a turn runs the live work card says all of it (its lanes, the sessions its agent waits on): no second row.
	const turnRuns = useSessionStore(state => state.isStreaming);
	// One fact, one place (#48): while the side panel shows, the session's work is there and nothing floats above the
	// composer; while it is closed the composer's work rail says it and its pane mark (`data-work-rail`) hides the row.
	const panelHolds = usePanelHoldsWork();
	const shown = !panelHolds && !turnRuns && (listed > 0 || now.unlisted || routinesNow.count > 0);
	return { tabId, shown, now };
}
