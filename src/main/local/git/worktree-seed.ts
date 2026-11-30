/**
 * Prepares a worktree Momo just created (`createWorktree`: the worktree dialog, Autopilot, the agent's
 * `momo_session_open` worktrees), so a parallel session does not start without the project's local files.
 *
 * 1. `.worktreeinclude` at the main checkout's root (the cross-tool convention Orca and others read): one path or
 *    glob per line, copied from the main checkout only when git ignores it there. The whole seed is one request to
 *    the core process (`git.worktreeSeed`, `native/momo/crates/core/src/git/seed.rs`, which holds its rules):
 *    held to the repository-lock step it is made in, so a stopped step cancels it.
 * 2. `.momo/worktree-setup` (`.momo/worktree-setup.cmd` on Windows), only when that file exists in the new
 *    worktree or the main checkout (the core looks: `git.worktreeHook`): run in the worktree under the setup
 *    supervisor (its whole process tree dies with a timeout, a quit or a crash), `SETUP_TIMEOUT_MS`, output logged to
 *    the worktree's own git dir. A failure is reported, never fatal: the worktree stays. The script is the
 *    repository's own, run with the user's rights, as the agent's first `bun install` there would be.
 *    It runs only as the person approved it (W01, Orca's created-worktree setup trust): the core compares the
 *    script's content with the approved ones of its repository (`git/seed.rs` `trust_verdict`; the main checkout's
 *    own script of a repository first seen counts as approved, the one that always ran there), and the supervisor
 *    hashes it again right before it starts. Content nobody approved does not run: the report says `held`, and the
 *    person is asked through the `[Momo]` card (the calling session's, else a dialog over the front window); a yes
 *    records the content and runs it in that worktree then, a no leaves it unrun and asks again next time. Every
 *    create, a retry, a prepare step and a paired device's create on this computer pass this one gate
 *    (`runWorktreeHook`).
 *
 * `runWorktreeHook` also runs `.momo/worktree-pre-merge` (in the worktree, before `momo_merge` starts git),
 * `.momo/worktree-post-merge` (in the parent checkout, after the merge landed) and `.momo/worktree-archive` (in
 * the worktree, before Momo removes it: Orca's archive script, `execute-worktree-removal.ts:162-188`; a failure keeps
 * the worktree), found and logged the same way.
 *
 * The script runs under the core binary's supervise mode (`momo-core --supervise`, `superviseWorktreeHook`), not as a
 * request of the running core. A hook is a shell whose children (`bun install`) must end with it at its timeout, and
 * it must never outlive the app. The running core's processes end with a dead core because they stay in its process
 * group, so on POSIX it cannot give a hook a group of its own to kill, and a hook in it would end with every restart
 * of the core; the supervisor is a process beside each command that does both.
 *
 * Stock omp (18.12.1) has neither: no `worktreeinclude` and no worktree hook in its sources, and worktree creation
 * here is Momo's own (`worktree.ts`), so nothing of stock is duplicated.
 */

import { createHash } from "node:crypto";
import { promises as fs } from "node:fs";
import * as path from "node:path";
import { AGENT_CARD_PREFIX } from "../../../shared/agent-control";
import type { WorktreeBaseFetch, WorktreeSeedReport, WorktreeSetupReport } from "../../../shared/rpc-types";
import { CoreError } from "../../core/process";
import { currentStepSignal, fencedEffect } from "../../serial-chain";
import { superviseWorktreeHook } from "../../setup/supervisor";
import { type BridgeClient, LocalCommandError } from "../types";
import { coreGit, DEFAULT_TIMEOUT_MS } from "./exec";

const WORKTREE_INCLUDE_FILE = ".worktreeinclude";
export const SETUP_TIMEOUT_MS = 120_000;
const runFoundHook = fencedEffect("worktree hook", superviseWorktreeHook);
/** The repository's own scripts around a worktree's life: made, either side of `momo_merge`, and before it goes. */
export type WorktreeHook = "setup" | "pre-merge" | "post-merge" | "archive";
const HOOK_EXTENSION = process.platform === "win32" ? ".cmd" : "";
export const WORKTREE_HOOK_SCRIPTS: Record<WorktreeHook, string> = {
	setup: `.momo/worktree-setup${HOOK_EXTENSION}`,
	"pre-merge": `.momo/worktree-pre-merge${HOOK_EXTENSION}`,
	"post-merge": `.momo/worktree-post-merge${HOOK_EXTENSION}`,
	archive: `.momo/worktree-archive${HOOK_EXTENSION}`,
};
/** What `momo_merge` may spend in hooks: one before the merge, one after. */
export const MERGE_HOOKS_BUDGET_MS = 2 * SETUP_TIMEOUT_MS;
/**
 * How long a seed may start new entries; what it has not reached by then is skipped as `budget`. The request waits
 * one git timeout more, for a `check-ignore` that started just before.
 */
export const SEED_BUDGET_MS = DEFAULT_TIMEOUT_MS;
/** Longest `prepareWorktree` holds `worktree_create`'s answer (the seed and its last git, the hook's git dir, the hook). */
export const WORKTREE_PREPARE_BUDGET_MS = 3 * DEFAULT_TIMEOUT_MS + SETUP_TIMEOUT_MS;
/** How much of a script the approval question shows. */
const QUESTION_SCRIPT_CHARS = 4000;

/** One approval question: the `[Momo]` card's title and text. */
export interface SetupQuestion {
	title: string;
	message: string;
}
/** Where approvals are kept (`<userData>/worktree-hook-approvals.json`); null: the core's memory only (tests). */
let approvalsFile: string | null = null;
/** Asks the person when no session can show the card (a schedule, an agent's or a paired device's create): the front window's dialog. */
let askOutside: ((question: SetupQuestion) => Promise<boolean>) | null = null;
/** Open questions by repository and content: a second worktree with the same content waits for the same answer. */
const asking = new Map<
	string,
	{ worktrees: Map<string, { primary: string; worktree: string; cwd: string }>; settled: Promise<void> }
>();

/** Resolves once every question asked so far is answered and what it allowed has run (tests, and a quit's wait). */
export async function setupQuestionsSettled(): Promise<void> {
	await Promise.all([...asking.values()].map(open => open.settled));
}

/** index.ts: the approvals file and the dialog for a create no session asked for. */
export function setSetupApproval(options: {
	file: string | null;
	askOutside: ((question: SetupQuestion) => Promise<boolean>) | null;
}): void {
	approvalsFile = options.file;
	askOutside = options.askOutside;
}

/** Records the person's yes to `sha256`, the content of `primary`'s setup hook (the draft sheet's save too). */
export function approveSetupHook(primary: string, sha256: string): Promise<void> {
	return coreGit("git.worktreeHookApprove", { file: approvalsFile, primary, sha256 }, 0);
}

/**
 * Copies the main checkout's `.worktreeinclude` matches into `target`; null when the repo has no such file.
 * `pretendClones` is a test's stand-in for the volume: that many files count as cloned, every later one is refused as
 * a volume without reflinks refuses it.
 */
export function seedWorktree(
	primary: string,
	target: string,
	deps: { pretendClones?: number; admit?: boolean; waitId?: string } = {},
): Promise<WorktreeSeedReport | null> {
	return coreGit("git.worktreeSeed", { primary, target, budgetMs: SEED_BUDGET_MS, ...deps }, 2);
}

/**
 * Runs the repository's script for `hook` in `where.cwd`; null when there is none (the worktree's own file wins over
 * the main checkout's). The log lands in the worktree's git dir.
 */
export async function runWorktreeHook(
	hook: WorktreeHook,
	where: { primary: string; worktree: string; cwd: string; timeoutMs?: number },
	/** The session that asked for the worktree: its `[Momo]` card asks about a setup hook nobody approved. */
	bridge?: Pick<BridgeClient, "request">,
): Promise<WorktreeSetupReport | null> {
	const { primary, worktree, cwd, timeoutMs = SETUP_TIMEOUT_MS } = where;
	const found = await coreGit<{
		script: string;
		logPath: string;
		sha256?: string;
		trust?: "run" | "ask";
	} | null>(
		"git.worktreeHook",
		{
			primary,
			worktree,
			script: WORKTREE_HOOK_SCRIPTS[hook],
			log: `momo-worktree-${hook}.log`,
			...(hook === "setup" ? { trust: { file: approvalsFile } } : {}),
		},
		1,
	);
	if (!found) return null;
	if (found.trust === "ask" && found.sha256) {
		askSetupApproval({ primary, worktree, cwd }, found.script, found.sha256, bridge);
		return {
			script: WORKTREE_HOOK_SCRIPTS[hook],
			ok: false,
			exitCode: null,
			timedOut: false,
			durationMs: 0,
			logPath: found.logPath,
			outputTail: "",
			held: "ask",
		};
	}
	return runFoundHook(hook, { primary, worktree, cwd, timeoutMs }, found, currentStepSignal());
}

/**
 * Asks once per repository and content whether the setup script that did not run may; the worktree stays ready
 * meanwhile. A yes records the content and runs it in every worktree that waited for it; a no, a dismissed card or
 * no window records nothing, so the next create with that content asks again.
 */
function askSetupApproval(
	where: { primary: string; worktree: string; cwd: string },
	script: string,
	sha256: string,
	bridge?: Pick<BridgeClient, "request">,
): void {
	const key = `${where.primary}\0${sha256}`;
	const open = asking.get(key);
	if (open) {
		open.worktrees.set(where.worktree, where);
		return;
	}
	const worktrees = new Map([[where.worktree, where]]);
	const settled = (async () => {
		const text = await fs.readFile(script, "utf8").catch(() => "");
		const shown =
			text.length > QUESTION_SCRIPT_CHARS ? `${text.slice(0, QUESTION_SCRIPT_CHARS)}\n…` : text || "(unreadable)";
		const question: SetupQuestion = {
			title: `${AGENT_CARD_PREFIX}Run the changed worktree setup script?`,
			message: [
				`${script} is not the setup script approved for ${where.primary}, so it did not run in ${where.worktree}. The worktree is ready without it.`,
				"Allow runs it there now and whenever this exact content comes again; Don't allow keeps it from running.",
				"",
				shown,
			].join("\n"),
		};
		let answer: boolean | null = null;
		if (bridge)
			answer = await bridge
				.request<{ approved: boolean }>("agent_control.confirm", question)
				.then(reply => reply.approved === true)
				.catch(() => null);
		if (answer === null && askOutside) answer = await askOutside(question).catch(() => null);
		if (!answer) return;
		await approveSetupHook(where.primary, sha256);
		for (const worktree of worktrees.values()) await runWorktreeHook("setup", worktree, bridge).catch(() => null);
	})()
		.catch(() => undefined)
		.finally(() => {
			if (asking.get(key)?.settled === settled) asking.delete(key);
		});
	asking.set(key, { worktrees, settled });
}

/** Whether the repository has a script for `hook` (the worktree's own or the main checkout's); runs nothing. */
export async function hasWorktreeHook(hook: WorktreeHook, primary: string, worktree: string): Promise<boolean> {
	const found = await coreGit<{ script: string } | null>(
		"git.worktreeHook",
		{ primary, worktree, script: WORKTREE_HOOK_SCRIPTS[hook], log: `momo-worktree-${hook}.log` },
		1,
	).catch(() => null);
	return found !== null;
}

/**
 * The repository's archive hook before a removal of `worktree` (the person's Remove, an agent session's safe removal,
 * disk care's sweep, an orphan's and an unused open's; stock's `worktree.onExit` removal runs none): null when it has
 * none or it ran well, else the clause that says why the worktree stays.
 */
export async function archiveHookRefusal(primary: string, worktree: string): Promise<string | null> {
	const script = WORKTREE_HOOK_SCRIPTS.archive;
	try {
		const report = await runWorktreeHook("archive", { primary, worktree, cwd: worktree });
		if (!report || report.ok) return null;
		const how = report.timedOut ? "timed out" : `failed (exit ${report.exitCode})`;
		return `its ${script} ${how}; log ${report.logPath}`;
	} catch (error) {
		return `its ${script} could not run (${error instanceof Error ? error.message : String(error)})`;
	}
}

/**
 * The setup hook's text for `commands` on this computer (FX21: a draft from another tool's config, `setup-draft.ts`):
 * a POSIX shell script that stops at the first failure, or on Windows a batch file whose every line is `call`ed (a
 * bare `npm` there would end the batch) and stops at the first failure.
 */
export function setupScriptText(commands: readonly string[]): string {
	if (process.platform === "win32")
		return [
			"@echo off",
			// The draft spells the hook's variables as sh does; cmd reads `%NAME%`.
			...commands.map(command => `call ${command.replace(/\$\{(MOMO_[A-Z_]+)\}/g, "%$1%")} || exit /b 1`),
			"",
		].join("\r\n");
	return ["#!/bin/sh", "set -e", ...commands, ""].join("\n");
}

/** Whether the main checkout `primary` has a setup hook (a draft is offered only when it has none). */
export async function hasSetupScript(primary: string): Promise<boolean> {
	return fs.stat(path.join(primary, WORKTREE_HOOK_SCRIPTS.setup)).then(
		() => true,
		() => false,
	);
}

/**
 * Saves the person's setup hook (`text`, as they read and edited it) in the main checkout `primary`. Refused when the
 * repository already has one: a draft never replaces a script someone wrote.
 */
export async function saveSetupScript(primary: string, text: string): Promise<{ path: string }> {
	const file = path.join(primary, WORKTREE_HOOK_SCRIPTS.setup);
	await fs.mkdir(path.dirname(file), { recursive: true });
	try {
		await fs.writeFile(file, text, { flag: "wx", mode: 0o755 });
	} catch (error) {
		if ((error as NodeJS.ErrnoException).code === "EEXIST")
			throw new LocalCommandError(`${WORKTREE_HOOK_SCRIPTS.setup} already exists.`, "setup_exists");
		throw error;
	}
	// The person read and saved this text: it is the approved content of the repository's setup.
	await approveSetupHook(primary, createHash("sha256").update(text).digest("hex"));
	return { path: file };
}

/** Both steps after a successful `worktree add`; neither ever fails the creation. */
export async function prepareWorktree(
	primary: string,
	target: string,
	admit = false,
	waitId?: string,
	bridge?: Pick<BridgeClient, "request">,
): Promise<{ seed?: WorktreeSeedReport; setup?: WorktreeSetupReport }> {
	const seed = await seedWorktree(primary, target, { admit, waitId }).catch((error): WorktreeSeedReport => {
		if (error instanceof CoreError && ["worktree_admission", "cancelled", "timeout"].includes(error.code))
			throw error;
		return {
			copied: 0,
			bytes: 0,
			cloned: false,
			skipped: [{ path: WORKTREE_INCLUDE_FILE, reason: error instanceof Error ? error.message : String(error) }],
		};
	});
	const setup = await runWorktreeHook("setup", { primary, worktree: target, cwd: target }, bridge);
	return { ...(seed ? { seed } : {}), ...(setup ? { setup } : {}) };
}

/** One line for the agent's `momo_session_open` notes and Autopilot's log, or null when no step ran. */
export function describePreparation(result: {
	base?: WorktreeBaseFetch;
	seed?: WorktreeSeedReport;
	setup?: WorktreeSetupReport;
}): string | null {
	const parts: string[] = [];
	if (result.base) {
		const { ref, fetched, behind, subjects, error } = result.base;
		parts.push(
			error
				? `${ref} not fetched (${error}); cut from the local copy`
				: fetched
					? `${ref} fetched: ${behind} new commit(s)${subjects.length ? ` (${subjects.join("; ")})` : ""}`
					: `${ref} fetched under 30 s ago`,
		);
	}
	if (result.seed) {
		const skipped = result.seed.skipped.length;
		parts.push(
			`.worktreeinclude copied ${result.seed.copied} file(s)${result.seed.cloned ? " (reflink)" : ""}${
				skipped
					? `, skipped ${skipped} (${result.seed.skipped
							.slice(0, 3)
							.map(item => `${item.path}: ${item.reason}`)
							.join("; ")})`
					: ""
			}`,
		);
	}
	if (result.setup) {
		const setup = result.setup;
		parts.push(
			setup.held
				? `${setup.script} not run: its content is not the approved one; the person was asked to allow it`
				: setup.ok
					? `${setup.script} ran (${Math.round(setup.durationMs / 1000)}s)`
					: `${setup.script} ${setup.timedOut ? "timed out" : `failed (exit ${setup.exitCode})`}, log ${setup.logPath}`,
		);
	}
	return parts.length ? parts.join("; ") : null;
}
