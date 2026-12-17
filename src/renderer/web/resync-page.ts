/**
 * One in-place resync pass of the web page (resync.ts `PageResync` runs it after a reconnect that missed events):
 * read again, from the host, everything the missed pushes would have changed — what a page load would have read at
 * start — without touching the composer, the scroll position or an open sheet.
 *
 * - the tab list, as the whole truth (`reconcileTabs({resync})`: a restarted host gave its tabs new ids);
 * - every visible tab's session: state, transcript tail, queue, subagents, goal and settings (`recoverTabSession`
 *   merges into what is shown and runs while a reply streams); a background tab reads the rest when shown;
 * - the status texts, widgets and title the tabs show, and the asks and approvals main still holds (`settleTabExtensionUiRequests`: missed ones appear, answered ones go);
 * - the paired-host snapshot, every computer's session summaries (what each row shows of a session's run and its
 *   subagents, whole: `loadHostedSessions`) and the shown session lists;
 * - each visible tab's opened sessions (`agent_control_review`): main's pushes of that list were lost with the socket,
 *   and a phone holds no tab of those sessions, so the list is all its board and strip have of them;
 * - the bots and items feeds (`reloadBotFeeds`, #183): a bot made or changed here by a paired device or the CLI is
 *   known to this page only by a push. Best effort: each feed retries a failed read itself, so it never fails a pass.
 *
 * Imported dynamically by web-boot.ts once the app has loaded (it reads the stores).
 */
import { recoverTabSession } from "../hooks/session-hydration";
import { syncDesktopVisibility } from "../hooks/use-rpc-events";
import { useAgentReviewStore } from "../stores/agent-review";
import { reloadBotFeeds } from "../stores/bots";
import { loadHostedSessions } from "../stores/hosted-sessions";
import { loadRemoteState } from "../stores/remote";
import { refreshHeldSessionLists } from "../stores/session-list";
import {
	captureTabExtensionUiRequests,
	restoreTabExtensionUiRequests,
	settleTabExtensionUiRequests,
	tabAwaitsAccount,
	useTabsStore,
	visibleTabIds,
} from "../stores/tabs";

/** A strict desktop loss pass acknowledges only when all applicable authoritative reads succeeded. */
export async function resyncPage(options?: { strict?: boolean }): Promise<boolean> {
	// Refresh the shell's last acknowledged visibility in case a change raced with a lost connection.
	const visibilitySynced = !options?.strict || (await syncDesktopVisibility(true));
	if (!(await useTabsStore.getState().reconcileTabs({ resync: true }))) return false;
	const state = useTabsStore.getState();
	const sessions = visibleTabIds(state).flatMap(tabId => {
		const status = state.tabs.find(tab => tab.id === tabId)?.status;
		if (status !== "ready" && status !== "running") return [];
		return [recoverTabSession(tabId, options?.strict ? "all" : "core")];
	});
	reloadBotFeeds();
	const before = captureTabExtensionUiRequests();
	const [open, shown, sessionReads, reads] = await Promise.all([
		window.omp.ui.openRequests(),
		window.omp.ui.shownState(),
		Promise.allSettled(sessions),
		Promise.allSettled([
			loadRemoteState(),
			loadHostedSessions(),
			refreshHeldSessionLists(),
			// A tab waiting for an account runs no omp to ask (its read fails "Sidecar not connected" and would fail the pass).
			...visibleTabIds(state)
				.filter(tabId => !tabAwaitsAccount(tabId))
				.map(tabId => useAgentReviewStore.getState().refresh(tabId)),
		]),
	]);
	const settled = settleTabExtensionUiRequests(open, before);
	if (settled) restoreTabExtensionUiRequests(shown);
	const lists = reads[2];
	return (
		visibilitySynced &&
		settled &&
		sessionReads.every(result => result.status === "fulfilled" && result.value) &&
		lists?.status === "fulfilled" &&
		lists.value === true &&
		reads.every(result => result.status === "fulfilled") &&
		(!options?.strict || reads.every(result => result.status === "fulfilled" && result.value === true))
	);
}
