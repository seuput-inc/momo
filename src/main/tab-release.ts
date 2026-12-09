/**
 * The part of closing a tab only main can do. The core pool judges and releases the tab
 * (`crates/core/src/ipc/tabs.rs`), both for the window's own `tab:close` and for main closing a tab on an agent's
 * behalf (`tabs.agentClose`, `AgentControlHostDeps.releaseTab`), and asks this step as `tabs.ipcPort.prepareClose`.
 */
import type { AutoCloseTurn } from "../shared/ipc-types";
import type { SidecarPool } from "./sidecar-pool";
import type { ClientWindow } from "./web/client-window";
import type { FileEditTarget } from "./web/file-edit-reports";
import { readLiveLifecycleSettings, type WorktreeLifecycle } from "./worktree-lifecycle";

export interface TabReleaseDeps {
	sidecarPool: Pick<SidecarPool, "sidecarForTab" | "isHostedView" | "canReleaseTab" | "fileEdits">;
	/** A tab owning a `worktree.onStart` worktree re-reads `worktree.onExit` from its live session before it goes. */
	worktreeLifecycle: Pick<WorktreeLifecycle, "refreshExitPolicy">;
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
