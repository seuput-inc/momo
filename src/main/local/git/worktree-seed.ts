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
 *    script's content with the approved ones of its repository (`git/seed.rs` `trust_verdict`; a repository first
 *    seen has none, so its main checkout's own script is asked about once too), and the supervisor
 *    hashes the bytes it runs right before it starts them. Content nobody approved does not run: the report says
 *    `held`, and the person is asked on this computer only (a native dialog in the app's language showing the whole
 *    script; never a session card an agent, a paired device or the phone could answer); a yes records the content
 *    and runs it in that worktree then, a no leaves it unrun and asks again next time. Every create, a retry, a
 *    prepare step and a paired device's create on this computer pass this one gate (`runWorktreeHook`).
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

import { promises as fs } from "node:fs";
import * as path from "node:path";
import type { WorktreeBaseFetch, WorktreeSeedReport, WorktreeSetupReport } from "../../../shared/rpc-types";
import { CoreError } from "../../core/process";
import { currentStepSignal, fencedEffect } from "../../serial-chain";
import { superviseWorktreeHook } from "../../setup/supervisor";
import { LocalCommandError } from "../types";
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

/**
 * One approval question (W01): the script whose exact text the person reads, for which main checkout and worktree.
 * `text` is the whole script as the core read it, the same bytes its SHA-256 (`sha256`) names.
 */
export interface SetupQuestion {
	script: string;
	repo: string;
	worktree: string;
	text: string;
}
/** Where approvals are kept (`<userData>/worktree-hook-approvals.json`); null: the core's memory only (tests). */
let approvalsFile: string | null = null;
/**
 * Asks the person on this computer, the host (ipc.ts: a native dialog over the front window, in the app's language):
 * never a session's card, which an agent, a paired device or the phone could answer. True only for their Allow.
 */
let askOnHost: ((question: SetupQuestion) => Promise<boolean>) | null = null;
/** Tells the person on the host how a run they allowed went (ipc.ts: an OS notification). */
let tellOnHost: ((worktree: string, report: WorktreeSetupReport | null, error?: string) => void) | null = null;
/** A worktree whose setup waits for a question; `decided` resolves once the answer and the run it allowed ended. */
interface Waiting {
	primary: string;
	worktree: string;
	cwd: string;
	decided: PromiseWithResolvers<void>;
}
/** Open questions by repository and content: a second worktree with the same content waits for the same answer. */
const asking = new Map<string, { worktrees: Map<string, Waiting>; settled: Promise<void> }>();

/** Resolves once every question asked so far is answered and what it allowed has run (tests wait on it). */
export async function setupQuestionsSettled(): Promise<void> {
	await Promise.all([...asking.values()].map(open => open.settled));
}

/**
 * Resolves once the question `worktree`'s setup script waits on is answered and, after an Allow, its run there ended
 * (ran, failed or refused), including any question that run opened about content changed meanwhile; at once when it
 * waits on none. A restore waits on it before it puts its archive back (`restoreSavedWorktree`), so the archived files
 * go over what the script made and are never lost to it.
 */
export function setupDecided(worktree: string): Promise<void> {
	for (const open of asking.values()) {
		const waiting = open.worktrees.get(worktree);
		if (waiting) return waiting.decided.promise;
	}
	return Promise.resolve();
}

/** ipc.ts: the approvals file, the host's question and its report. */
export function setSetupApproval(options: {
	file: string | null;
	askOnHost: ((question: SetupQuestion) => Promise<boolean>) | null;
	tellOnHost?: ((worktree: string, report: WorktreeSetupReport | null, error?: string) => void) | null;
}): void {
	approvalsFile = options.file;
	askOnHost = options.askOnHost;
	tellOnHost = options.tellOnHost ?? null;
}

/** Records the person's yes to `sha256`, the content of `primary`'s setup hook. */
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
 * the main checkout's). The log lands in the worktree's git dir. `approved`: the SHA-256 the host's dialog showed and
 * the person allowed; the setup script then runs only with exactly that content (down to the supervisor's last check),
 * never another one approved earlier (the W01 review's blocker 2).
 */
export async function runWorktreeHook(
	hook: WorktreeHook,
	where: { primary: string; worktree: string; cwd: string; timeoutMs?: number; approved?: string },
): Promise<WorktreeSetupReport | null> {
	const { primary, worktree, cwd, timeoutMs = SETUP_TIMEOUT_MS, approved } = where;
	const found = await coreGit<{
		script: string;
		logPath: string;
		sha256?: string;
		trust?: "run" | "ask";
		text?: string;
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
	// Put back meanwhile to an older approved content: not what the person allowed, so it does not run. Content nobody
	// approved is asked about again below.
	if (approved !== undefined && found.sha256 !== approved && found.trust !== "ask")
		throw new LocalCommandError(
			`${WORKTREE_HOOK_SCRIPTS[hook]} changed after it was shown for approval; it was not run.`,
			"setup_changed",
		);
	if (found.trust === "ask") {
		// A script that cannot be shown whole (not text, over the core's review cap) is never offered for a yes.
		if (found.sha256 && found.text !== undefined)
			askSetupApproval({ primary, worktree, cwd }, found.script, found.sha256, found.text);
		return {
			script: WORKTREE_HOOK_SCRIPTS[hook],
			ok: false,
			exitCode: null,
			timedOut: false,
			durationMs: 0,
			logPath: found.logPath,
			outputTail: "",
			held: found.text === undefined ? "unreadable" : "ask",
		};
	}
	return runFoundHook(hook, { primary, worktree, cwd, timeoutMs }, found, currentStepSignal());
}

/**
 * Asks once per repository and content, on the host only, whether the setup script that did not run may; the
 * worktree stays ready meanwhile. The question shows `text`, the very bytes `sha256` names, so a yes covers exactly
 * what was read; a later run checks the bytes again right before it starts (supervisor). A yes records the content
 * and runs it in every worktree that waited, each run's outcome told on the host; a no, a dismissed dialog or no
 * window records nothing and runs nothing, and the next create with that content asks again.
 */
function askSetupApproval(
	where: { primary: string; worktree: string; cwd: string },
	script: string,
	sha256: string,
	text: string,
): void {
	const key = `${where.primary}\0${sha256}`;
	const waiting = (): Waiting => ({ ...where, decided: Promise.withResolvers<void>() });
	const open = asking.get(key);
	if (open) {
		if (!open.worktrees.has(where.worktree)) open.worktrees.set(where.worktree, waiting());
		return;
	}
	const worktrees = new Map([[where.worktree, waiting()]]);
	const entry = { worktrees, settled: Promise.resolve() };
	// Listed before the body starts and taken off in its own `finally`, before its promise settles: a worktree arriving
	// later never joins a question whose runs are over (the cross-review of 2820b8d, follow-up 3).
	asking.set(key, entry);
	entry.settled = (async () => {
		try {
			const ask = askOnHost;
			if (!ask) return;
			const allowed = await ask({ script, repo: where.primary, worktree: where.worktree, text }).catch(() => false);
			if (!allowed) return;
			try {
				await approveSetupHook(where.primary, sha256);
			} catch (error) {
				// The yes could not be recorded (a full or read-only disk): nothing runs, and each worktree that waited is
				// told so on the host instead of hearing nothing (the re-review of 1 Dec 2026, defect 19).
				const why = error instanceof Error ? error.message : String(error);
				for (const worktree of worktrees.values()) tellOnHost?.(worktree.worktree, null, why);
				return;
			}
			for (const worktree of worktrees.values()) {
				try {
					// Exactly the content the dialog showed (blocker 2), never what the file holds by now.
					const report = await runWorktreeHook("setup", { ...worktree, approved: sha256 });
					// Held again (the script changed since it was read): its new question is the news, not a failure, and
					// this worktree is decided only with that question's answer and run (the delta review's B1). It leaves
					// this question first, so a later look for its wait never finds this one again: resolving with the new
					// question's promise locks this one to it, and that one to this one would be a cycle that never
					// settles (the cross-review of 2820b8d, blocker 2).
					if (report?.held === "ask") {
						worktrees.delete(worktree.worktree);
						worktree.decided.resolve(setupDecided(worktree.worktree));
					} else if (!report?.held) tellOnHost?.(worktree.worktree, report);
				} catch (error) {
					tellOnHost?.(worktree.worktree, null, error instanceof Error ? error.message : String(error));
				} finally {
					worktree.decided.resolve();
				}
			}
		} finally {
			if (asking.get(key) === entry) asking.delete(key);
			for (const worktree of worktrees.values()) worktree.decided.resolve();
		}
	})().catch(() => undefined);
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
	return { path: file };
}

/** Both steps after a successful `worktree add`; neither ever fails the creation. */
export async function prepareWorktree(
	primary: string,
	target: string,
	admit = false,
	waitId?: string,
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
	const setup = await runWorktreeHook("setup", { primary, worktree: target, cwd: target });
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
			setup.held === "unreadable"
				? `${setup.script} not run: its content is not the approved one and cannot be shown for review (not text, or over 256 KB)`
				: setup.held
					? `${setup.script} not run: its content is not the approved one; the person was asked on this computer`
					: setup.ok
						? `${setup.script} ran (${Math.round(setup.durationMs / 1000)}s)`
						: `${setup.script} ${setup.timedOut ? "timed out" : `failed (exit ${setup.exitCode})`}, log ${setup.logPath}`,
		);
	}
	return parts.length ? parts.join("; ") : null;
}
