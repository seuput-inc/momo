/**
 * What a folder belongs to, read from git: the project a linked worktree was cut from and what the worktree is
 * for. The checkouts Momo makes (`~/momo/workspaces/<repo>/<name>`, an older Momo's `~/.omp/wt/gui-<name>-<hash7>`)
 * are named after a run, so showing the folder name tells the person little; the origin is the main checkout's folder
 * name (`git rev-parse --git-common-dir`) and the branch says what the worktree is (`autopilot/<run>`,
 * `momo/agent/<slug>`, an older `omp/agent/<slug>`).
 * The local core identifies the checkout. The page and its host share the branch and folder naming rules.
 */

import { isWorkspaceWorktreeFolder } from "./momo-paths";

export type WorktreeKind = "autopilot" | "agent" | "other";

export interface ProjectOrigin {
	/** The main checkout's folder name. */
	project: string;
	/** The main checkout's path. */
	root: string;
	/** Null for a main checkout; for a linked worktree what it is for. */
	worktree: { kind: WorktreeKind; branch: string | null; slug: string } | null;
}

/** The words a worktree's kind goes by (localized by the renderer). */
export interface WorktreeKindLabels {
	autopilot: string;
	agent: string;
}

export const AUTOPILOT_BRANCH_PREFIX = "autopilot/";
/** The branch prefix of an agent's worktree (the core's `git::AGENT_BRANCH_PREFIXES`). */
export const AGENT_BRANCH_PREFIX = "momo/agent/";
/** An older Momo's agent branch prefix: its branches are still agents'. */
export const LEGACY_AGENT_BRANCH_PREFIX = "omp/agent/";

/** Whether a branch is an agent worktree's, under today's prefix or the older one. */
export function isAgentBranch(branch: string | null): boolean {
	return Boolean(branch?.startsWith(AGENT_BRANCH_PREFIX) || branch?.startsWith(LEGACY_AGENT_BRANCH_PREFIX));
}

export function worktreeKindOf(branch: string | null): WorktreeKind {
	if (branch?.startsWith(AUTOPILOT_BRANCH_PREFIX)) return "autopilot";
	if (isAgentBranch(branch)) return "agent";
	return "other";
}

export interface AutopilotRun {
	run: string;
	child: boolean;
}

/**
 * The Autopilot run a branch belongs to: `autopilot/<run>` is the run's own checkout, `autopilot/<run>-c<N>-<area>`
 * one of the children it opened for cycle N (the bridge's `autopilotChildBranch`). Null for any other branch.
 */
export function autopilotRunOf(branch: string | null): AutopilotRun | null {
	if (!branch?.startsWith(AUTOPILOT_BRANCH_PREFIX)) return null;
	const name = branch.slice(AUTOPILOT_BRANCH_PREFIX.length);
	const run = /^(.+?)-c\d+-[a-z0-9]+(?:-[a-z0-9]+)*$/.exec(name)?.[1];
	return run ? { run, child: true } : { run: name, child: false };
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

export interface OriginFacts {
	/** `git rev-parse --git-common-dir` (absolute). */
	commonDir: string;
	/** `git rev-parse --git-dir` (absolute). */
	gitDir: string;
	/** The current branch; null on a detached HEAD. */
	branch: string | null;
	/** The cwd's checkout (`--show-toplevel`), when it has one (not in a bare repository). */
	toplevel: string | null;
	/** The first entry of `git worktree list`: where the common dir does not say (a bare or relocated git dir). */
	primary: string | null;
}

/** What the worktree is called beside its project: the kind's word, the child's title, or the plain branch. */
export function worktreeLabel(origin: ProjectOrigin, labels: WorktreeKindLabels, title?: string | null): string | null {
	const worktree = origin.worktree;
	if (!worktree) return null;
	if (worktree.kind === "autopilot") return labels.autopilot;
	if (worktree.kind === "agent") return title?.trim() || labels.agent;
	return worktree.branch ?? worktree.slug;
}

/** `acme-web · Autopilot`: one line for a title bar, a board or a list; a main checkout is its folder name. */
export function projectDisplayName(
	origin: ProjectOrigin | null | undefined,
	fallback: string,
	labels: WorktreeKindLabels,
	title?: string | null,
): string {
	if (!origin) return fallback;
	const label = worktreeLabel(origin, labels, title);
	return label ? `${origin.project} · ${label}` : fallback;
}
