/**
 * PR Center commands over the `gh` CLI (port of fork rpc-pr.ts). gh's runs and their rules (the checkout's GitHub
 * repository, the list, a PR's detail and one file's diff, create, merge, review, comment, the conversation, edit and
 * PR drafts) run in the core process (`native/momo/crates/core/src/gh`); this is their typed client, which keeps
 * the checks of what the page sent that come before the repository is read (a PR number, the text a review or comment
 * needs, and its trim), the resolved stock omp launch environment, the checkout through the bridge, and
 * the timeouts. Failures map to typed codes: gh_missing / gh_unauthenticated / not_a_repo / no_github_remote /
 * pr_not_found / pr_create_failed / pr_checkout_failed / pr_draft_failed / pr_merge_failed / pr_review_failed /
 * pr_edit_failed. A checkout whose `origin` is GitLab, Gitea, Bitbucket or Azure DevOps is read by the core's
 * `forge/` (G01): the list, a PR's detail and one file's diff, with glab handed over for GitLab; its refusals are the
 * `host_*` codes and `pr_host_unsupported` for what only GitHub does.
 */
import type {
	RpcPrComments,
	RpcPrCreateResult,
	RpcPrDetail,
	RpcPrDraftResult,
	RpcPrListFilter,
	RpcPrListItem,
	RpcPrListView,
	RpcPrMergeMethod,
	RpcPrRepo,
	RpcPrReviewEvent,
} from "../../../shared/rpc-types";
import { CoreError } from "../../core/process";
import { scrubUpdateText } from "../../update-redaction";
import type { BridgeClient, OmpRuntime } from "../types";
import { LocalCommandError } from "../types";
import { coreGh, DEFAULT_TIMEOUT_MS, GH_TEXT_TIMEOUT_MS } from "./exec";

const DRAFT_TIMEOUT_MS = 170_000;
const PR_CREATE_TIMEOUT_MS = 110_000;
const PR_MERGE_TIMEOUT_MS = 110_000;

/**
 * Longest each command runs before main answers, counting every git/gh step on
 * its slowest path at that step's timeout (finding the repository is two: repo
 * root and `gh repo view`). The renderer's RPC timeouts (shared/rpc-client.ts)
 * must not be shorter, or it reports a failure while the work still lands.
 */
export const PR_COMMAND_BUDGETS_MS = {
	pr_repo: 2 * DEFAULT_TIMEOUT_MS,
	pr_list: 3 * DEFAULT_TIMEOUT_MS,
	pr_get: 3 * DEFAULT_TIMEOUT_MS,
	pr_diff: 3 * DEFAULT_TIMEOUT_MS,
	// + current branch, two revisions at up to two rev-parses each, then log/diff in parallel.
	pr_draft: 8 * DEFAULT_TIMEOUT_MS + DRAFT_TIMEOUT_MS,
	pr_create: 2 * DEFAULT_TIMEOUT_MS + PR_CREATE_TIMEOUT_MS,
	// Preflight plus the bridge's bounded stock checkout (including clone/fetch).
	pr_checkout: 2 * DEFAULT_TIMEOUT_MS + 600_000,
	pr_merge: 2 * DEFAULT_TIMEOUT_MS + PR_MERGE_TIMEOUT_MS,
	pr_review: 3 * DEFAULT_TIMEOUT_MS,
	pr_comments: 4 * DEFAULT_TIMEOUT_MS,
	pr_edit: 3 * DEFAULT_TIMEOUT_MS,
	pr_comment: 3 * DEFAULT_TIMEOUT_MS,
} as const;

/**
 * The core's longest look for the checkout's GitHub repository: the root, `gh repo view`, and when that fails gh's
 * sign-in check (`auth status` with `--active`, then without it on a gh older than 2.40).
 */
export const GITHUB_REPO_MS = 2 * DEFAULT_TIMEOUT_MS + 2 * GH_TEXT_TIMEOUT_MS;

/**
 * The codes the core refuses a PR Center or GitHub center request with, which the page gets as the command's `code`.
 * `gh_paused`: GitHub's rate limit or the background pace holds the request (core `gh/gate.rs`), its message ends with
 * `paused until <ISO time>`.
 */
const REFUSALS = new Set([
	"gh_missing",
	"gh_unauthenticated",
	"gh_paused",
	"not_a_repo",
	"no_github_remote",
	"pr_not_found",
	"pr_create_failed",
	"pr_draft_failed",
	"pr_merge_failed",
	"pr_review_failed",
	"pr_edit_failed",
	"github_failed",
	// Projects (v2): the token lacks the project scope; a view this page cannot draw, or too large to read whole.
	"gh_project_scope",
	"project_unsupported",
	"project_too_large",
	// Another host's pull requests (core `forge/`): a sign-in it refused or is missing, an account it does not allow,
	// a repository it does not have, its rate limit, no answer, or an action only GitHub takes.
	"host_unauthenticated",
	"host_forbidden",
	"host_not_found",
	"host_rate_limited",
	"host_unreachable",
	"host_busy",
	"host_failed",
	"pr_host_unsupported",
	"glab_missing",
	"glab_unauthenticated",
	"gitlab_failed",
	"gitlab_untrusted_host",
]);

/**
 * One gh request to the core (`timeoutMs`: see `coreGh`); its refusals keep their code. `glab`: a PR Center read, which
 * a GitLab checkout answers through glab.
 */
export async function ghRequest<T>(
	method: string,
	params: object,
	timeoutMs: number,
	options: { glab?: boolean } = {},
): Promise<T> {
	try {
		return await coreGh<T>(method, params, timeoutMs, undefined, options);
	} catch (error) {
		if (error instanceof CoreError && REFUSALS.has(error.code))
			throw new LocalCommandError(error.message, error.code);
		throw error;
	}
}

const errorText = (error: unknown) => (error instanceof Error ? error.message : String(error));

export function prRepo(cwd: string): Promise<RpcPrRepo> {
	return ghRequest("gh.prRepo", { cwd }, GITHUB_REPO_MS, { glab: true });
}

/** `background`: an automatic re-read, held behind GitHub's rate limit and pace. */
export function prList(
	cwd: string,
	input: {
		state?: "open" | "closed" | "merged" | "all";
		limit?: number;
		view?: RpcPrListView;
		filter?: RpcPrListFilter;
		background?: boolean;
	},
): Promise<RpcPrListItem[]> {
	return ghRequest("gh.prList", { cwd, ...input }, GITHUB_REPO_MS + DEFAULT_TIMEOUT_MS, { glab: true });
}

export function prGet(cwd: string, input: { number: number; background?: boolean }): Promise<RpcPrDetail> {
	return ghRequest("gh.prGet", { cwd, ...input }, GITHUB_REPO_MS + DEFAULT_TIMEOUT_MS, { glab: true });
}

/** One file's unified-diff slice (lazy per expand — the file index rides pr_get). */
export function prDiff(cwd: string, input: { number: number; path: string }): Promise<{ diff: string }> {
	return ghRequest("gh.prDiff", { cwd, ...input }, GITHUB_REPO_MS + DEFAULT_TIMEOUT_MS, { glab: true });
}

/** The first title/body object, including an object inside malformed surrounding model prose. */
function readDraft(output: string): RpcPrDraftResult | null {
	for (let start = output.indexOf("{"); start !== -1; start = output.indexOf("{", start + 1)) {
		let depth = 0;
		let quoted = false;
		for (let i = start; i < output.length; i++) {
			const ch = output[i];
			if (quoted) {
				if (ch === "\\") i++;
				else if (ch === '"') quoted = false;
			} else if (ch === '"') quoted = true;
			else if (ch === "{") depth++;
			else if (ch === "}" && --depth === 0) {
				try {
					const row: unknown = JSON.parse(output.slice(start, i + 1));
					if (
						row &&
						typeof row === "object" &&
						"title" in row &&
						typeof row.title === "string" &&
						"body" in row &&
						typeof row.body === "string"
					) {
						return { title: row.title.trim(), body: row.body.trim() };
					}
				} catch {}
				break;
			}
		}
	}
	return null;
}

/** AI-draft title/body from the head branch's commits + change summary, via stock `omp -p`. */
export async function prDraft(
	cwd: string,
	omp: Pick<OmpRuntime, "run">,
	input: { base?: string; head?: string },
): Promise<RpcPrDraftResult> {
	const { root, prompt } = await ghRequest<{ root: string; prompt: string }>(
		"gh.prDraftPrompt",
		{ cwd, ...input },
		GITHUB_REPO_MS + 6 * DEFAULT_TIMEOUT_MS,
	);
	// The tab's guarded run reads Credit use at launch, after the checkout lookup, not before it. `--tools=` (no built-in
	// tools), not `--no-tools`: omp 19.2 refuses `--no-tools` beside the Credit use run's `-e` (stock cli/args.ts).
	const output = await omp
		.run(["-p", "--no-session", "--tools=", "--no-lsp"], { cwd: root, input: prompt, timeoutMs: DRAFT_TIMEOUT_MS })
		.catch((error: unknown) => {
			throw new LocalCommandError(`Draft failed: ${errorText(error)}`, "pr_draft_failed");
		});
	const draft = output.code === 0 ? readDraft(output.stdout) : null;
	if (draft) return draft;
	const { GH_TOKEN, GITHUB_TOKEN, GH_ENTERPRISE_TOKEN, GITHUB_ENTERPRISE_TOKEN } = process.env;
	const detail = scrubUpdateText((output.stderr || output.stdout).trim(), [
		GH_TOKEN,
		GITHUB_TOKEN,
		GH_ENTERPRISE_TOKEN,
		GITHUB_ENTERPRISE_TOKEN,
	]);
	throw new LocalCommandError(`The model did not return a draft${detail ? `: ${detail}` : ""}`, "pr_draft_failed");
}

/**
 * `gh pr create` with the flags stock tools/gh-pr-checkout.ts#executePrCreate passes for the same input (stock needs a
 * live ToolSession, so the bridge; PR Center creates from main with no session), pinned to stock by
 * pr-create-stock.test.ts.
 */
export function prCreate(
	cwd: string,
	input: { title: string; body: string; base?: string; head?: string; draft?: boolean },
): Promise<RpcPrCreateResult> {
	return ghRequest(
		"gh.prCreate",
		{ cwd, ...input, timeoutMs: PR_CREATE_TIMEOUT_MS },
		GITHUB_REPO_MS + PR_CREATE_TIMEOUT_MS,
	);
}

/** Stock checkout writes the PR branch metadata that stock pr_push consumes. */
export async function prCheckout(
	cwd: string,
	input: { number: number },
	bridge: Pick<BridgeClient, "request">,
): Promise<{ path: string; branch: string }> {
	const number = checkPrNumber(input.number, "pr_checkout_failed");
	const { repo } = await ghRequest<{ repo: string }>("gh.repo", { cwd }, GITHUB_REPO_MS);
	try {
		return await bridge.request<{ path: string; branch: string }>("git.pr_checkout", { number, repo });
	} catch (error) {
		throw new LocalCommandError(errorText(error), "pr_checkout_failed");
	}
}

function checkPrNumber(number: number, code: string): number {
	if (!Number.isSafeInteger(number) || number <= 0)
		throw new LocalCommandError(`Invalid PR number: ${String(number)}`, code);
	return number;
}

/**
 * Merge on GitHub with the chosen method. `--repo` keeps gh from touching the
 * local checkout: with it, `--delete-branch` removes only the remote head branch.
 */
export async function prMerge(
	cwd: string,
	input: { number: number; method: RpcPrMergeMethod; deleteBranch?: boolean },
): Promise<{ merged: true }> {
	const number = checkPrNumber(input.number, "pr_merge_failed");
	return ghRequest(
		"gh.prMerge",
		{ cwd, number, method: input.method, deleteBranch: input.deleteBranch, timeoutMs: PR_MERGE_TIMEOUT_MS },
		GITHUB_REPO_MS + PR_MERGE_TIMEOUT_MS,
	);
}

export async function prReview(
	cwd: string,
	input: { number: number; event: RpcPrReviewEvent; body: string },
): Promise<{ submitted: true }> {
	const number = checkPrNumber(input.number, "pr_review_failed");
	const body = input.body.trim();
	if (input.event !== "approve" && !body)
		throw new LocalCommandError("A comment or change request needs text", "pr_review_failed");
	return ghRequest("gh.prReview", { cwd, number, event: input.event, body }, GITHUB_REPO_MS + DEFAULT_TIMEOUT_MS);
}

export async function prComment(cwd: string, input: { number: number; body: string }): Promise<{ submitted: true }> {
	const number = checkPrNumber(input.number, "pr_review_failed");
	const body = input.body.trim();
	if (!body) throw new LocalCommandError("A comment needs text", "pr_review_failed");
	return ghRequest("gh.prComment", { cwd, number, body }, GITHUB_REPO_MS + DEFAULT_TIMEOUT_MS);
}

/** Conversation comments, reviews and inline review comments, oldest first. */
export async function prComments(cwd: string, input: { number: number }): Promise<RpcPrComments> {
	const number = checkPrNumber(input.number, "pr_not_found");
	return ghRequest("gh.prComments", { cwd, number }, GITHUB_REPO_MS + DEFAULT_TIMEOUT_MS);
}

export async function prEdit(
	cwd: string,
	input: { number: number; title?: string; body?: string; base?: string },
): Promise<{ edited: true }> {
	const number = checkPrNumber(input.number, "pr_edit_failed");
	return ghRequest("gh.prEdit", { cwd, ...input, number }, GITHUB_REPO_MS + DEFAULT_TIMEOUT_MS);
}
