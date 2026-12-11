/**
 * What this computer's sessions work in (`shared/session-target.ts`), for every view of them: this computer's
 * windows and phone pages through IPC, a paired computer through `sessions.targets`/`sessions.artwork` on the link.
 * The git, the journal reads and the image lookups are the core's (`crates/base/src/repo_images`): it answers a
 * list from git and its image cache only, and looks images up, bounded and cached, only when asked by root.
 */
import * as path from "node:path";
import { z } from "zod";
import type { GithubBranchPr } from "../shared/github";
import { SESSION_TARGET_BATCH, type SessionArtworks, type SessionTargets } from "../shared/session-target";
import { DEFAULT_TIMEOUT_MS, heldAnswer } from "./local/git/exec";
import { githubCommand } from "./local/git/github";

const MAX_PATH = 4096;
/** The core's own bound on one image lookup, past the git's. */
const ARTWORK_LOOKUP_MS = 15_000;

/** The rows to resolve: the boundary every caller (IPC, the link) parses with. */
export const SessionTargetsParams = z.object({
	sessions: z
		.array(z.object({ sessionPath: z.string().min(1).max(MAX_PATH), cwd: z.string().max(MAX_PATH) }))
		.max(SESSION_TARGET_BATCH),
});

/** The repository roots whose images to look up. */
export const SessionArtworkParams = z.object({
	roots: z.array(z.string().min(1).max(MAX_PATH)).max(SESSION_TARGET_BATCH),
});

/** A row's checkout whose pull request to read: its repository root and branch (`SessionTarget`). */
export const SessionPullRequestParams = z.object({
	root: z.string().min(1).max(MAX_PATH).refine(path.isAbsolute, "root must be absolute"),
	branch: z.string().min(1).max(255),
});

/** The same native query serves local page requests and this computer's paired host endpoint. */
export async function sessionTargets(params: z.infer<typeof SessionTargetsParams>): Promise<SessionTargets> {
	return (await heldAnswer<SessionTargets>("sessions.targets", async () => params, DEFAULT_TIMEOUT_MS)).result;
}

export async function sessionArtwork(params: z.infer<typeof SessionArtworkParams>): Promise<SessionArtworks> {
	return (
		await heldAnswer<SessionArtworks>("sessions.artwork", async () => params, DEFAULT_TIMEOUT_MS + ARTWORK_LOOKUP_MS)
	).result;
}

/**
 * The pull request of a row's branch (`gh pr list --head`, its open one else its newest; null: none), read in the
 * repository's own root on this computer. Always a background read: rows ask on their own, paced by the renderer
 * (`stores/branch-prs.ts`), and the core's gate holds them while GitHub's quota is low.
 */
export function sessionPullRequest(params: z.infer<typeof SessionPullRequestParams>): Promise<GithubBranchPr | null> {
	return githubCommand(
		params.root,
		{ op: "pr_for_branch", branch: params.branch },
		true,
	) as Promise<GithubBranchPr | null>;
}
