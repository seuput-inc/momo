/**
 * What a session row shows of a session's run, from the summary of the computer that runs it
 * (`shared/session-summary.ts`) by the one rule every surface reads (`lib/session-run.ts`), plus what a folded header
 * counts of it. This computer's rows, a paired host's rows, a family row and every folded header read
 * it, on a desktop window, a paired computer's view and a phone page alike. Pure.
 */
import type { IpcAgentBackendId, RemoteOpenedTab, SessionInfo } from "../../../../shared/ipc-types";
import { canDeleteSessionRow, isNativeSessionId } from "../../../../shared/native-session";
import { type SessionSummary, unsavedSessionKey } from "../../../../shared/session-summary";
import { type RowActivity, tabOfRow } from "../../../../shared/sidebar-rows";
import { type RunFacts, type SessionRun, sessionRun } from "../../../lib/session-run";
import type { SessionTab } from "../../../stores/tabs";
import { type FoldSignal, type FoldSummary, foldSummary, sessionFoldSignal } from "./fold-summary";

/** Resolve the running holder even while its owner ref is promoted to a saved journal. */
export function ownerSummary(
	summaries: ReadonlyMap<string, SessionSummary>,
	row: SessionInfo,
): SessionSummary | undefined {
	const direct = summaries.get(row.path);
	if (!row.ownerTabId) return direct;
	for (const key of [row.path, row.viewPath, unsavedSessionKey(row.ownerTabId)]) {
		const found = key && summaries.get(key);
		if (found && found.tabId === row.ownerTabId) return found;
	}
	return [...summaries.values()].find(summary => summary.tabId === row.ownerTabId);
}

/** A row's run state (`sessionRun`) and `fold`, what a folded header counts of it. */
export function summaryRowState(
	facts: RunFacts | undefined,
	unreadDone = false,
): SessionRun & { fold: FoldSignal | null } {
	const run = sessionRun(facts, unreadDone);
	return { ...run, fold: sessionFoldSignal({ waiting: run.ask, running: run.running, done: run.done }) };
}

/**
 * Whether a paired host's row offers Delete: a session the host keeps (its file, or a Provider CLI / Direct API
 * session it lists), never a tab's row before its first write (`tab:<id>`). The host verifies a native session's owner
 * itself from the tabs that hold it (`host-services.ts` `#deleteSession`), so no tab of this window has to hold it
 * (#37: a host's empty native chat had neither Close nor Delete).
 */
export function hostRowDeletable(path: string, tab?: { backend?: IpcAgentBackendId; resumeHandle?: unknown }): boolean {
	return !path.startsWith("tab:") && (canDeleteSessionRow(path, tab) || isNativeSessionId(path));
}

/** A close can leave the journal pending. Only a live summary can show work in that case. */
export function rowWorking(run: SessionRun, row: SessionInfo): boolean {
	return run.running || (!run.signal && !row.personClosedChild && row.status === "pending");
}

/** An idle summary can outlast its tab. It cannot keep a known closed loose child on screen. */
export function looseChildHeld(row: SessionInfo, held: ReadonlySet<string>, tabs: readonly SessionTab[]): boolean {
	if (!held.has(row.path)) return false;
	if (!row.personClosedChild || row.heldOnHost) return true;
	const tab = tabOfRow(tabs, row);
	return tab !== undefined && !tab.ghost;
}

/**
 * What the sort and the sleep rule (`sidebarRows`) read of a row: its own prompt waits on the person, it works (its
 * run, else the index's `pending` for a session no tab of its computer runs), or neither.
 */
export function rowActivity(facts: RunFacts | undefined, row: SessionInfo): RowActivity {
	const run = sessionRun(facts);
	if (run.ask) return "waiting";
	return rowWorking(run, row) ? "working" : null;
}

/**
 * A stand-in for a tab another view of the computer holds on a paired device (`RemoteOpenedTab`): what the family
 * rule (`familyRows`) reads of it, as of the tab the holding window has.
 */
export function remoteOpenedTab(tab: RemoteOpenedTab): SessionTab {
	const { tabId, here: _here, ...facts } = tab;
	return { ...facts, id: tabId, unreadDone: false };
}

/**
 * A folded host section's summary, read without its list (a folded host's list is not read): the host's summaries,
 * each session once, by the rows' rule. A session a session here opened there is a row of both sections.
 */
export function hostSectionSummary(summaries: readonly SessionSummary[]): FoldSummary {
	return foldSummary(summaries.map(summary => summaryRowState(summary).fold));
}
