/**
 * The part of closing a tab only main can do, shared by the window's own `tab:close` (the core pool judges and
 * releases it, `crates/core/src/ipc/tabs.rs`, and asks `tabs.ipcPort.prepareClose`) and by main closing a paired web
 * page's tab on an agent's behalf (`AgentControlHostDeps.releaseTab`), so the two never drift.
 */
import type { AutoCloseTurn } from "../shared/ipc-types";
import type { SidecarPool } from "./sidecar-pool";
import type { ClientWindow } from "./web/client-window";
import type { FileEditTarget } from "./web/file-edit-reports";
import { readLiveLifecycleSettings, type WorktreeLifecycle } from "./worktree-lifecycle";

export interface TabReleaseDeps {
	sidecarPool: Pick<
		SidecarPool,
		| "sidecarForTab"
		| "windowOfTab"
		| "detachViewer"
		| "isHostedView"
		| "canReleaseTab"
		| "releaseTab"
		| "fileEdits"
		| "announceClosed"
	>;
	/** A tab owning a `worktree.onStart` worktree re-reads `worktree.onExit` from its live session before it goes. */
	worktreeLifecycle: Pick<WorktreeLifecycle, "refreshExitPolicy">;
	closeTabTerminals(windowId: number, tabId: string): void;
}

export interface TabClosePrep {
	/** An automatic close's turn: a paired host closes that turn of its own tab first. */
	expectedTurn?: AutoCloseTurn;
	/** The person's guarded close: a paired host closes its tab only if idle (`"hostClosed"`). */
	rejectIfBusy?: boolean;
	/** An agent's close of a paired page's tab: no paired host is told to close while that page names it dirty. */
	unlessDirty?: FileEditTarget;
	/** An agent's close: still wanted after the exit-policy read. */
	stillUnsaved?: () => boolean;
}

/**
 * Before the pool releases the owner's tab: a tab owning a `worktree.onStart` worktree re-reads `worktree.onExit` from
 * its live session (stock reads it at shutdown; the pool's release then hands the exit to worktree-lifecycle.ts), and
 * a paired host closes its own tab first: an automatic close's turn, or `rejectIfBusy`'s idle close (then
 * `"hostClosed"`, so the mirror's busy state no longer refuses). False refuses the close.
 */
export async function prepareTabClose(
	deps: TabReleaseDeps,
	win: ClientWindow,
	tabId: string,
	prep: TabClosePrep = {},
): Promise<boolean | "hostClosed"> {
	const pool = deps.sidecarPool;
	const sidecar = pool.sidecarForTab(win, tabId);
	if (!sidecar) return false;
	if (!pool.isHostedView(tabId)) {
		await deps.worktreeLifecycle.refreshExitPolicy(tabId, () => readLiveLifecycleSettings(sidecar));
	}
	if (prep.stillUnsaved && !prep.stillUnsaved()) return false;
	const { expectedTurn, unlessDirty } = prep;
	if (expectedTurn !== undefined) {
		if (!sidecar.closeHostTurn) return true;
		if (!pool.canReleaseTab(tabId, expectedTurn)) return false;
		if (unlessDirty && pool.fileEdits(unlessDirty, tabId) === "dirty") return false;
		if (!(await sidecar.closeHostTurn(expectedTurn.host ?? null))) return false;
		return pool.sidecarForTab(win, tabId) === sidecar;
	}
	if (prep.rejectIfBusy !== true || !sidecar.closeHostIfIdle) return true;
	if (!(await sidecar.closeHostIfIdle())) return false;
	return pool.sidecarForTab(win, tabId) === sidecar && "hostClosed";
}

/**
 * Main closes `tabId` of `win` for an agent, the steps of the core's `tab:close`: a viewer window only leaves another
 * window's tab (never on an automatic close's `expectedTurn`, the owner's alone); the owner's tab is prepared
 * (`prepareTabClose`), released by the pool, and its terminals closed; the window then hears it closed. `unlessDirty`:
 * false when a live connection of that page names the tab dirty, which the core checks in the step that removes the
 * tab (`releaseTab`), so a report landing during the exit-policy read or the host close still keeps it.
 */
export async function closeAgentTab(
	deps: TabReleaseDeps,
	win: ClientWindow,
	tabId: string,
	unlessDirty?: FileEditTarget,
	expectedTurn?: AutoCloseTurn,
	stillUnsaved?: () => boolean,
): Promise<boolean> {
	const pool = deps.sidecarPool;
	if (!pool.sidecarForTab(win, tabId)) return false;
	if (expectedTurn !== undefined) {
		if (pool.windowOfTab(tabId)?.webContents.id !== win.webContents.id) return false;
	} else if (pool.detachViewer(win, tabId)) {
		pool.announceClosed(win, tabId);
		return true;
	}
	if (!(await prepareTabClose(deps, win, tabId, { expectedTurn, unlessDirty, stillUnsaved }))) return false;
	if (!pool.releaseTab(tabId, expectedTurn, unlessDirty)) return false;
	deps.closeTabTerminals(win.webContents.id, tabId);
	pool.announceClosed(win, tabId);
	return true;
}
