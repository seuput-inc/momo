/**
 * What a folder belongs to, read from git: the project a linked worktree was cut from and what the worktree is
 * for. The checkouts Momo makes (`~/momo/workspaces/<repo>/<name>`, an older Momo's `~/.omp/wt/gui-<name>-<hash7>`)
 * are named after a run, so showing the folder name tells the person little; the origin is the main checkout's folder
 * name (`git rev-parse --git-common-dir`) and the branch says what the worktree is (`momo/agent/<slug>`, an older `omp/agent/<slug>`).
 * The local core identifies the checkout. The page and its host share the branch and folder naming rules.
 */

import { isWorkspaceWorktreeFolder } from "./momo-paths";

export type WorktreeKind = "agent" | "other";

export interface ProjectOrigin {
	/** The main checkout's folder name. */
	project: string;
	/** The main checkout's path. */
	root: string;
	/** Null for a main checkout; for a linked worktree what it is for. */
	worktree: { kind: WorktreeKind; branch: string | null; slug: string } | null;
}

/** The branch prefix of an agent's worktree (the core's `git::AGENT_BRANCH_PREFIXES`). */
export const AGENT_BRANCH_PREFIX = "momo/agent/";
/** An older Momo's agent branch prefix: its branches are still agents'. */
export const LEGACY_AGENT_BRANCH_PREFIX = "omp/agent/";

/** Whether a branch is an agent worktree's, under today's prefix or the older one. */
export function isAgentBranch(branch: string | null): boolean {
	return Boolean(branch?.startsWith(AGENT_BRANCH_PREFIX) || branch?.startsWith(LEGACY_AGENT_BRANCH_PREFIX));
}

export function worktreeKindOf(branch: string | null): WorktreeKind {
	if (isAgentBranch(branch)) return "agent";
	return "other";
}

/** Last segment of a path in either separator style, trailing separators ignored. */
export function pathBaseName(file: string): string {
	const parts = file.split(/[\\/]+/).filter(part => part !== "");
	return parts.at(-1) ?? file;
}

/** The folder name an older Momo's checkouts got from stock: `gui-<name>-<hash7>`, the name then the repository's hash. */
export const MOMO_WORKTREE_FOLDER = /^gui-(.+)-([0-9a-f]{7})$/;

/**
 * Whether a folder is named like a checkout Momo made (`~/momo/workspaces/<repo>/<name>`, or an older
 * `gui-<name>-<hash7>`): such a folder that is gone was a worktree, never a project.
 */
export function isMomoWorktreeFolder(folder: string): boolean {
	return MOMO_WORKTREE_FOLDER.test(pathBaseName(folder)) || isWorkspaceWorktreeFolder(folder);
}

/**
 * A worktree folder name without the decoration an older Momo added (`gui-<name>-<hash7>`), for a folder git can no
 * longer tell about (a removed worktree).
 */
export function worktreeFolderSlug(folder: string): string {
	const name = pathBaseName(folder);
	return MOMO_WORKTREE_FOLDER.exec(name)?.[1] ?? name;
}

/** What the worktree is called beside its project: the kind's word, the child's title, or the plain branch. */
export function worktreeLabel(origin: ProjectOrigin, agentLabel: string, title?: string | null): string | null {
	const worktree = origin.worktree;
	if (!worktree) return null;
	if (worktree.kind === "agent") return title?.trim() || agentLabel;
	return worktree.branch ?? worktree.slug;
}

/** `acme-web · Parallel work`: one line for a title bar, a board or a list; a main checkout is its folder name. */
export function projectDisplayName(
	origin: ProjectOrigin | null | undefined,
	fallback: string,
	agentLabel: string,
	title?: string | null,
): string {
	if (!origin) return fallback;
	const label = worktreeLabel(origin, agentLabel, title);
	return label ? `${origin.project} · ${label}` : fallback;
}
