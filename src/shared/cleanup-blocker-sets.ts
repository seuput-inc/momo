/**
 * What the person may do by hand when a protection applies to a workspace (after Orca at d75eb51c, MIT:
 * `src/shared/workspace-cleanup/workspace-cleanup.ts` `canQueueWorkspaceCleanupCandidate`,
 * `needsWorkspaceCleanupRemovalApproval` and `src/renderer/src/store/slices/workspace-cleanup/
 * workspace-cleanup-removal-targets.ts`). The automatic runner never removes past any protection.
 */
import type { CleanupBlocker } from "./ipc-types";

/**
 * Never removable by hand. Orca's queue blockers (main worktree, folder repo, disconnected host), and what is running
 * or open in it: Orca lets a live agent be stopped from its delete review and hands focus off an active workspace;
 * Momo blocks both, with Momo's own four (open tab, a process inside, a half-done operation, a git lock).
 */
export const BLOCKS_MANUAL_REMOVAL: ReadonlySet<CleanupBlocker> = new Set<CleanupBlocker>([
	"main-worktree",
	"folder-repo",
	"host-disconnected",
	"live-agent",
	"running-terminal",
	"terminal-liveness-unknown",
	"active-workspace",
	"dirty-editor-buffer",
	"open-tab",
	"process-inside",
	"operation-in-progress",
	"locked",
	// Never approvable: submodule checkouts hide their own work; a status git could not read is no list to approve;
	// a branch an earlier Momo saved work to is the person's to restore or delete.
	"submodules",
	"git-status-error",
	"saved-ref",
]);

/**
 * Removable by hand only after a second, explicit confirm that names the work lost (Orca's force approval for
 * `dirty-files`, `unpushed-commits`, `unknown-base` and `ignored-files`, and its one-shot consent for an unreadable
 * git status); the removal is then forced past git's own dirty-checkout refusal.
 */
export const NEEDS_FORCE_APPROVAL: ReadonlySet<CleanupBlocker> = new Set<CleanupBlocker>([
	"dirty-files",
	"unpushed-commits",
	"unknown-base",
	"ignored-files",
	// Which programs work in it cannot be read here (Windows): the person confirms that, by name.
	"process-unknown",
	// The session list could not be read, so whether a session used it lately is unknown: confirmed by name too.
	"sessions-unknown",
]);
