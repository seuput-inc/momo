import { createHash } from "node:crypto";
import * as fs from "node:fs/promises";
import * as path from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { CoreError, CoreProcess } from "../core/process";
import { coreGit } from "../local/git/exec";
import { gitSync } from "../local/git/test-repos";
import {
	prepareWorktree,
	setSetupApproval,
	setupQuestionsSettled,
	WORKTREE_HOOK_SCRIPTS,
} from "../local/git/worktree-seed";
import { DISK_CARE_FIRST_DELAY_MS, DISK_CARE_INTERVAL_MS } from "./care";
import { DAY_MS, diskCareWorld, exists, SLOW, write } from "./disk-care-fixture";
import { listSavedWorktrees, restoreSavedWorktree } from "./saved-worktrees";
import { TreeSizes } from "./tree-sizes";

const w = diskCareWorld();

afterEach(() => {
	vi.useRealTimers();
	vi.restoreAllMocks();
});

/** A core that cannot answer `methods` (it died, rests after failed starts, or ran out of time); others pass. */
function coreRefuses(...methods: string[]): void {
	const real = CoreProcess.prototype.call;
	vi.spyOn(CoreProcess.prototype, "call").mockImplementation(function (this: CoreProcess, method, ...rest) {
		if (methods.includes(method)) return Promise.reject(new CoreError("core_unavailable", "momo-core could not run"));
		return real.call(this, method, ...rest);
	});
}

describe("disk care", () => {
	it("groups SQLite sidecars under stats and includes missing roots as zero-byte rows", async () => {
		const omp = path.join(w.root, "home", ".omp");
		const stats = path.join(omp, "stats.db");
		const scratch = path.join(w.root, "no-scratch");
		const worktrees = path.join(w.root, "no-worktrees");
		for (const suffix of ["", "-wal", "-shm"]) await write(omp, `stats.db${suffix}`, "x".repeat(12_000));
		const sizes = new TreeSizes(null);
		const usage = await sizes.usage({
			userData: w.userData,
			worktreeRoot: worktrees,
			scratchRoot: scratch,
			caches: [],
		});
		const dbBytes = (await Promise.all(["", "-wal", "-shm"].map(suffix => sizes.bytes(stats + suffix)))).reduce(
			(sum, bytes) => sum + bytes,
		);
		const appBytes = await sizes.bytes(w.userData);
		expect(usage.parts).toEqual([
			{ id: "worktrees", path: worktrees, bytes: 0 },
			{ id: "sessions", path: path.join(omp, "agent", "sessions"), bytes: 0 },
			{ id: "ompLogs", path: path.join(omp, "logs"), bytes: 0 },
			{ id: "stats", path: stats, bytes: dbBytes },
			{ id: "appData", path: w.userData, bytes: appBytes },
			{ id: "scratch", path: scratch, bytes: 0 },
		]);
		expect(usage.total).toBe(dbBytes + appBytes);
	});

	it(
		"measures the disk again from the last run's reading, with the same parts a full walk finds",
		async () => {
			await w.busyWorktree("measured");
			await write(
				path.join(w.root, "home", ".bun", "install", "cache", "pkg@1.0.0"),
				"index.js",
				"x".repeat(50_000),
			);
			const first = await w.care().run("user");
			await write(
				path.join(w.root, "home", ".bun", "install", "cache", "pkg@2.0.0"),
				"index.js",
				"y".repeat(80_000),
			);
			const second = await w.care().run("user");
			const usageLines = w.logs.filter(([message]) => message === "usage").map(([, details]) => details.reused);
			expect(usageLines).toEqual([false, true]);
			for (const id of ["worktrees", "bunCache"] as const) {
				const part = second.usage?.parts.find(entry => entry.id === id);
				expect(part?.bytes, id).toBe(await new TreeSizes(null).bytes(part?.path ?? ""));
			}
			const bun = (state: typeof first) => state.usage?.parts.find(entry => entry.id === "bunCache")?.bytes ?? 0;
			expect(bun(second)).toBeGreaterThan(bun(first) + 70_000);
		},
		SLOW,
	);

	it(
		"an idle worktree with unlanded work stays after a run: nothing saved, nothing removed",
		async () => {
			const dir = await w.busyWorktree("idle");
			const tip = gitSync(w.repo, "rev-parse", "omp/agent/idle");
			// Landed: merged into main. Removing a whole workspace is the cleanup rules' job, not disk care's.
			const landed = await w.worktree("landed");
			await write(landed, "landed.ts", "x\n");
			gitSync(landed, "add", "landed.ts");
			gitSync(landed, "commit", "-q", "-m", "landed");
			gitSync(w.repo, "merge", "--ff-only", "-q", "omp/agent/landed");
			await write(landed, ".env", "TOKEN=only-here\n");

			// A month on: every worktree idle well past any rule an earlier Momo had.
			await w.care(Date.now() + 30 * DAY_MS).run("user");

			for (const kept of [dir, landed]) {
				expect(await exists(kept), kept).toBe(true);
				expect(w.listed(), kept).toContain(kept);
			}
			expect(gitSync(w.repo, "rev-parse", "omp/agent/idle")).toBe(tip);
			expect(await fs.readFile(path.join(dir, "feature.ts"), "utf8")).toBe("export const done = 1;\n");
			expect(await fs.readFile(path.join(dir, "README.md"), "utf8")).toBe("hello, edited\n");
			expect(await fs.readFile(path.join(dir, "notes/todo.md"), "utf8")).toBe("next: tests\n");
			expect(await fs.readFile(path.join(dir, ".env"), "utf8")).toBe("API_KEY=edited-in-worktree\n");
			expect(await fs.readFile(path.join(dir, "dist/handmade.html"), "utf8")).toBe("<p>my page</p>\n");
			expect(await fs.readFile(path.join(landed, ".env"), "utf8")).toBe("TOKEN=only-here\n");
			expect(gitSync(dir, "status", "--porcelain", "--untracked-files=all", "--", "README.md", "notes")).toBe(
				"M README.md\n?? notes/todo.md",
			);
			expect(w.savedRefs()).toEqual([]);
			expect(await listSavedWorktrees(w.repo, w.saved)).toEqual([]);
			expect(await exists(path.join(w.saved.dir, "saved.json"))).toBe(false);
			expect(await fs.readdir(path.join(w.saved.dir, "saved")).catch(() => [])).toEqual([]);
			const removals = w.logs.filter(([message]) => message === "worktree-saved" || message === "worktree-landed");
			expect(removals).toEqual([]);
		},
		SLOW,
	);

	it(
		"restores a worktree an earlier Momo saved, whole: its branch, its uncommitted work and its archive",
		async () => {
			const dir = await w.busyWorktree("idle");
			const tip = gitSync(w.repo, "rev-parse", "omp/agent/idle");
			const record = await w.savedByEarlierMomo(dir, [".env", "config/.env.local", "dist/handmade.html"]);
			expect(await exists(dir)).toBe(false);
			expect(await listSavedWorktrees(w.repo, w.saved)).toEqual([record]);

			const restored = await restoreSavedWorktree(record.id, w.saved);
			expect(restored).toMatchObject({ path: dir, branch: "omp/agent/idle", archive: { restored: 3, skipped: 0 } });
			expect(gitSync(w.repo, "rev-parse", "omp/agent/idle")).toBe(tip);
			expect(await fs.readFile(path.join(dir, "README.md"), "utf8")).toBe("hello, edited\n");
			expect(await fs.readFile(path.join(dir, "notes/todo.md"), "utf8")).toBe("next: tests\n");
			expect(await fs.readFile(path.join(dir, ".env"), "utf8")).toBe("API_KEY=edited-in-worktree\n");
			expect(await fs.readFile(path.join(dir, "dist/handmade.html"), "utf8")).toBe("<p>my page</p>\n");
			expect(await fs.readFile(path.join(dir, "feature.ts"), "utf8")).toBe("export const done = 1;\n");
			expect(await fs.readFile(path.join(dir, "config/.env.local"), "utf8")).toContain("sk-live-");
			// Uncommitted again, as it was: changed in the working tree, nothing staged.
			expect(gitSync(dir, "diff", "--name-only")).toBe("README.md");
			expect(gitSync(dir, "diff", "--cached", "--name-only")).toBe("");
			expect(await listSavedWorktrees(w.repo, w.saved)).toEqual([]);
			expect(await exists(path.join(w.saved.dir, "saved", record.id))).toBe(false);
		},
		SLOW,
	);

	it(
		"keeps an idle worktree an open tab, a running process, a lock or a half-done merge holds",
		async () => {
			const tab = await w.busyWorktree("tab");
			const proc = await w.busyWorktree("proc");
			const locked = await w.busyWorktree("locked");
			gitSync(w.repo, "worktree", "lock", locked);
			const merging = await w.busyWorktree("merging");
			await fs.writeFile(path.join(merging, "README.md"), "hello\n");
			gitSync(merging, "checkout", "-q", "--", "README.md");
			const gitDir = gitSync(merging, "rev-parse", "--absolute-git-dir");
			await fs.writeFile(path.join(gitDir, "MERGE_HEAD"), `${gitSync(w.repo, "rev-parse", "main")}\n`);
			w.open = [path.join(tab, "src")];
			w.processes = [path.join(proc, "notes")];

			await w.care().run("user");
			for (const dir of [tab, proc, locked, merging]) expect(w.listed(), dir).toContain(dir);
			expect(await fs.readFile(path.join(proc, ".env"), "utf8")).toBe("API_KEY=edited-in-worktree\n");
			// The process and the half-done merge are named in the log.
			const kept = w.logs.filter(([message]) => message === "kept").map(([, details]) => details.reason);
			expect(kept).toContain("a process works in it");
			expect(kept.some(reason => String(reason).includes("MERGE_HEAD"))).toBe(true);
			expect(await listSavedWorktrees(w.repo, w.saved)).toEqual([]);
		},
		SLOW,
	);

	it(
		"keeps everything where running processes cannot be told",
		async () => {
			const dir = await w.busyWorktree("unknown");
			w.processes = null;
			await w.care().run("user");
			expect(w.listed()).toContain(dir);
			expect(await exists(path.join(dir, "node_modules"))).toBe(true);
		},
		SLOW,
	);

	it(
		"restores the archive over what a setup script allowed after the restore wrote, and keeps it until then",
		async () => {
			// The W01 review's blocker 1: the restore put the archive back and dropped it at once while the setup script
			// waited for the person's Allow, and the script that ran after the Allow wrote its default over the `.env`.
			const dir = await w.worktree("restore-then-allow");
			await write(dir, ".env", "TOKEN=only-here\n");
			const record = await w.savedByEarlierMomo(dir, [".env"]);
			expect(await exists(dir)).toBe(false);
			expect(record).toMatchObject({ path: dir, archivedFiles: 1 });
			await write(
				w.repo,
				WORKTREE_HOOK_SCRIPTS.setup,
				process.platform === "win32" ? "@echo TOKEN=default> .env\r\n" : "printf 'TOKEN=default\\n' > .env\n",
			);
			const asked = Promise.withResolvers<(allowed: boolean) => void>();
			setSetupApproval({
				file: path.join(w.root, "approvals.json"),
				askOnHost: () => {
					const answer = Promise.withResolvers<boolean>();
					asked.resolve(answer.resolve);
					return answer.promise;
				},
			});
			try {
				const restoring = restoreSavedWorktree(record.id, w.saved);
				const allow = await asked.promise;
				// The dialog is open: the archive is still saved, whatever the restore does meanwhile.
				expect((await listSavedWorktrees(w.repo, w.saved)).map(saved => saved.id)).toEqual([record?.id]);
				allow(true);
				await restoring;
				await setupQuestionsSettled();
			} finally {
				setSetupApproval({ file: null, askOnHost: null });
			}
			expect(await fs.readFile(path.join(dir, ".env"), "utf8")).toBe("TOKEN=only-here\n");
			// What the script made is set aside beside it, never deleted.
			expect((await fs.readFile(path.join(dir, ".env.momo-before-restore"), "utf8")).trim()).toBe("TOKEN=default");
			expect(await listSavedWorktrees(w.repo, w.saved)).toEqual([]);
		},
		SLOW,
	);

	it(
		"keeps the archive saved through a second question the first Allow opened, and restores it after that one",
		async () => {
			// The delta review's B1: the script changed while its first question was open, the Allow asked again about the
			// new content, and the restore put the archive back and dropped it before that second answer; the new
			// content's Allow then wrote its default over the person's `.env`.
			const dir = await w.worktree("restore-ask-twice");
			await write(dir, ".env", "TOKEN=only-here\n");
			const record = await w.savedByEarlierMomo(dir, [".env"]);
			expect(record).toMatchObject({ path: dir, archivedFiles: 1 });
			const archived = path.join(w.saved.dir, "saved", record.id, "files", ".env");
			expect(await fs.readFile(archived, "utf8")).toBe("TOKEN=only-here\n");
			const hook = (value: string) =>
				process.platform === "win32" ? `@echo TOKEN=${value}> .env\r\n` : `printf 'TOKEN=${value}\\n' > .env\n`;
			await write(w.repo, WORKTREE_HOOK_SCRIPTS.setup, hook("first-default"));
			const second = Promise.withResolvers<(allowed: boolean) => void>();
			let questions = 0;
			setSetupApproval({
				file: path.join(w.root, "approvals.json"),
				askOnHost: async () => {
					questions += 1;
					if (questions === 1) {
						// Edited while the first dialog is open: its Allow finds content nobody approved and asks again.
						await write(w.repo, WORKTREE_HOOK_SCRIPTS.setup, hook("second-default"));
						return true;
					}
					const answer = Promise.withResolvers<boolean>();
					second.resolve(answer.resolve);
					return answer.promise;
				},
			});
			try {
				let restored = false;
				const restoring = restoreSavedWorktree(record.id, w.saved).then(result => {
					restored = true;
					return result;
				});
				const allow = await second.promise;
				// Give a restore that does not wait for the second answer the time to finish.
				for (let turn = 0; turn < 20 && !restored; turn += 1) await new Promise(resolve => setTimeout(resolve, 50));
				expect(restored).toBe(false);
				expect((await listSavedWorktrees(w.repo, w.saved)).map(saved => saved.id)).toEqual([record?.id]);
				expect(await fs.readFile(archived, "utf8")).toBe("TOKEN=only-here\n");
				allow(true);
				await restoring;
				await setupQuestionsSettled();
			} finally {
				setSetupApproval({ file: null, askOnHost: null });
			}
			expect(questions).toBe(2);
			expect(await fs.readFile(path.join(dir, ".env"), "utf8")).toBe("TOKEN=only-here\n");
			expect((await fs.readFile(path.join(dir, ".env.momo-before-restore"), "utf8")).trim()).toBe(
				"TOKEN=second-default",
			);
			expect(await listSavedWorktrees(w.repo, w.saved)).toEqual([]);
		},
		SLOW,
	);

	it(
		"finishes a restore the app quit during on the next try, and never takes over another checkout at that path",
		async () => {
			// The delta review's B2: quitting while the restore waited for the setup question left its checkout, and
			// every later Restore stopped at `path_exists` with the archive still saved.
			const dir = await w.worktree("restore-after-quit");
			await write(dir, ".env", "TOKEN=only-here\n");
			const record = await w.savedByEarlierMomo(dir, [".env"]);
			expect(record).toMatchObject({ path: dir, archivedFiles: 1 });
			const refused = () =>
				restoreSavedWorktree(record.id, w.saved).then(
					() => "restored",
					(error: { code?: string }) => error.code,
				);

			// Not this record's checkout: a folder of its own, then the same repository on another branch.
			await write(dir, "mine.txt", "kept\n");
			expect(await refused()).toBe("path_exists");
			expect(await fs.readFile(path.join(dir, "mine.txt"), "utf8")).toBe("kept\n");
			await fs.rm(dir, { recursive: true });
			gitSync(w.repo, "worktree", "add", "-q", "-b", "elsewhere", dir, "main");
			expect(await refused()).toBe("path_exists");
			expect(gitSync(dir, "branch", "--show-current")).toBe("elsewhere");
			expect(await exists(path.join(dir, ".env"))).toBe(false);
			gitSync(w.repo, "worktree", "remove", "--force", dir);

			// What the quit left: the restore's own checkout, nothing after it (no seeding, no setup, no archive).
			await coreGit(
				"disk.restoreCheckout",
				{
					path: record.path,
					repo: record.repo,
					branch: record.branch,
					head: record.head,
					savedBranch: record.savedBranch,
					staged: record.staged ?? null,
				},
				6,
			);
			expect(await exists(path.join(dir, ".env"))).toBe(false);
			expect((await listSavedWorktrees(w.repo, w.saved)).map(saved => saved.id)).toEqual([record.id]);
			const again = await restoreSavedWorktree(record.id, w.saved);
			expect(again).toMatchObject({ path: dir, archive: { restored: 1, skipped: 0 } });
			expect(await fs.readFile(path.join(dir, ".env"), "utf8")).toBe("TOKEN=only-here\n");
			expect(await listSavedWorktrees(w.repo, w.saved)).toEqual([]);
		},
		SLOW,
	);

	it(
		"refuses a checkout at the path someone worked in, touching nothing, and finishes one the restore left untouched",
		async () => {
			// The cross-review of 2820b8d, blocker 1: a linked worktree on the saved branch and HEAD was taken up whatever
			// it held. The restore wiped its staged index, skipped the saved work, wrote the archive over the person's
			// edited `credentials.json` (a tracked secret, archived to overwrite) and dropped the record and archive.
			await write(w.repo, "credentials.json", "CRED=committed\n");
			gitSync(w.repo, "add", "credentials.json");
			gitSync(w.repo, "commit", "-q", "-m", "credentials");
			const dir = await w.worktree("restore-worked-in");
			const branch = "omp/agent/restore-worked-in";
			await write(dir, "README.md", "saved-readme-edit\n");
			await write(dir, "saved-new.txt", "saved-untracked\n");
			await write(dir, "credentials.json", "CRED=saved-version\n");
			await write(dir, ".env", "TOKEN=saved-env\n");
			// The tracked secret an earlier Momo kept out of the saved commit, archived to overwrite on restore.
			const record = await w.savedByEarlierMomo(dir, [".env"], ["credentials.json"]);
			expect(record).toMatchObject({ path: dir, archivedFiles: 2 });
			expect(record.savedBranch).toMatch(/^momo\/saved\//);
			const archive = path.join(w.saved.dir, "saved", record.id);
			const restore = () =>
				restoreSavedWorktree(record.id, w.saved).then(
					() => "restored",
					(error: { code?: string }) => error.code,
				);
			const untouched = async () => {
				expect((await listSavedWorktrees(w.repo, w.saved)).map(saved => saved.id)).toEqual([record.id]);
				expect(await fs.readFile(path.join(archive, "files", "credentials.json"), "utf8")).toBe(
					"CRED=saved-version\n",
				);
				expect(await exists(path.join(dir, "saved-new.txt"))).toBe(false);
				expect(await exists(path.join(dir, ".env"))).toBe(false);
				expect(await exists(path.join(dir, "credentials.json.momo-before-restore"))).toBe(false);
			};

			// Recreated at the path on the same branch and HEAD: a staged edit, an edited secret, a file of their own.
			gitSync(w.repo, "worktree", "add", "-q", dir, branch);
			await write(dir, "README.md", "my-new-readme\n");
			gitSync(dir, "add", "README.md");
			await write(dir, "credentials.json", "CRED=my-new-production-key\n");
			await write(dir, "user-notes.txt", "mine\n");
			expect(await restore()).toBe("path_exists");
			expect(gitSync(dir, "diff", "--cached", "--name-only")).toBe("README.md");
			expect(await fs.readFile(path.join(dir, "README.md"), "utf8")).toBe("my-new-readme\n");
			expect(await fs.readFile(path.join(dir, "credentials.json"), "utf8")).toBe("CRED=my-new-production-key\n");
			expect(await fs.readFile(path.join(dir, "user-notes.txt"), "utf8")).toBe("mine\n");
			await untouched();
			gitSync(w.repo, "worktree", "remove", "--force", dir);

			// Detached at the saved HEAD while the branch is free (the restore would have put it on the branch), dirty.
			gitSync(w.repo, "worktree", "add", "-q", "--detach", dir, record.head);
			await write(dir, "mine.txt", "kept\n");
			expect(await restore()).toBe("path_exists");
			expect(await fs.readFile(path.join(dir, "mine.txt"), "utf8")).toBe("kept\n");
			await untouched();
			gitSync(w.repo, "worktree", "remove", "--force", dir);

			// What a quit while the setup question waited leaves: the restore's checkout with the saved work, untouched.
			await coreGit(
				"disk.restoreCheckout",
				{
					path: record.path,
					repo: record.repo,
					branch: record.branch,
					head: record.head,
					savedBranch: record.savedBranch,
					staged: record.staged ?? null,
				},
				6,
			);
			expect(await fs.readFile(path.join(dir, "saved-new.txt"), "utf8")).toBe("saved-untracked\n");
			const again = await restoreSavedWorktree(record.id, w.saved);
			expect(again).toMatchObject({ path: dir, branch, archive: { restored: 2, skipped: 0 } });
			expect(await fs.readFile(path.join(dir, "README.md"), "utf8")).toBe("saved-readme-edit\n");
			expect(await fs.readFile(path.join(dir, "saved-new.txt"), "utf8")).toBe("saved-untracked\n");
			expect(await fs.readFile(path.join(dir, "credentials.json"), "utf8")).toBe("CRED=saved-version\n");
			expect(await fs.readFile(path.join(dir, ".env"), "utf8")).toBe("TOKEN=saved-env\n");
			expect(await listSavedWorktrees(w.repo, w.saved)).toEqual([]);
			expect(await exists(archive)).toBe(false);
		},
		SLOW,
	);

	it.each([
		["Allow", true],
		["Don't allow", false],
	])(
		"finishes a restore whose question chains A → B → C while A's Allow still runs another worktree (%s on C)",
		async (_answer, allowLast) => {
			// The cross-review of 2820b8d, blocker 2: A's Allow handed the restored worktree to question B and moved on to a
			// second worktree that waited on A; B's Allow then found the restored worktree still listed under A and tied
			// the two waits to each other, so the restore never ended.
			const dir = await w.worktree("restore-chain");
			await write(dir, ".env", "TOKEN=only-here\n");
			const record = await w.savedByEarlierMomo(dir, [".env"]);
			expect(record).toMatchObject({ path: dir, archivedFiles: 1 });
			const win = process.platform === "win32";
			const hook = (value: string, slow = false) =>
				win
					? `${slow ? "@ping -n 3 127.0.0.1 > nul\r\n" : ""}@echo TOKEN=${value}> .env\r\n`
					: `${slow ? "sleep 2\n" : ""}printf 'TOKEN=${value}\\n' > .env\n`;
			// A takes a while to run, so B is answered (and C asked) while A's Allow still runs it in the other worktree.
			const scriptA = hook("first-default", true);
			await write(w.repo, WORKTREE_HOOK_SCRIPTS.setup, scriptA);
			const other = await w.worktree("restore-chain-other");
			await write(other, WORKTREE_HOOK_SCRIPTS.setup, scriptA);
			const asked: string[] = [];
			setSetupApproval({
				file: path.join(w.root, "approvals.json"),
				askOnHost: async question => {
					asked.push(question.text);
					if (asked.length === 1) {
						// The other worktree's setup waits on the same question A.
						expect((await prepareWorktree(w.repo, other)).setup?.held).toBe("ask");
						await write(w.repo, WORKTREE_HOOK_SCRIPTS.setup, hook("second-default"));
						return true;
					}
					if (asked.length === 2) {
						await new Promise(resolve => setTimeout(resolve, 300));
						await write(w.repo, WORKTREE_HOOK_SCRIPTS.setup, hook("third-default"));
						return true;
					}
					return allowLast;
				},
			});
			let outcome: string;
			try {
				const restoring = restoreSavedWorktree(record.id, w.saved).then(() => "restored");
				await vi.waitFor(() => expect(asked.length).toBe(3), { timeout: 20_000, interval: 50 });
				await setupQuestionsSettled();
				outcome = await Promise.race([
					restoring,
					new Promise<string>(resolve => setTimeout(() => resolve("still waiting"), 15_000)),
				]);
			} finally {
				setSetupApproval({ file: null, askOnHost: null });
			}
			expect(outcome).toBe("restored");
			expect(asked).toEqual([scriptA, hook("second-default"), hook("third-default")]);
			expect(await fs.readFile(path.join(other, ".env"), "utf8")).toMatch(/^TOKEN=first-default\r?\n$/);
			expect(await fs.readFile(path.join(dir, ".env"), "utf8")).toBe("TOKEN=only-here\n");
			if (allowLast)
				expect((await fs.readFile(path.join(dir, ".env.momo-before-restore"), "utf8")).trim()).toBe(
					"TOKEN=third-default",
				);
			else expect(await exists(path.join(dir, ".env.momo-before-restore"))).toBe(false);
			expect(await listSavedWorktrees(w.repo, w.saved)).toEqual([]);
		},
		SLOW,
	);

	it(
		"leaves a worktree with a half-done merge or rebase whole: its build output stays, landed or not",
		async () => {
			const merging = await w.busyWorktree("merge-artifacts");
			const mergeDir = gitSync(merging, "rev-parse", "--absolute-git-dir");
			await fs.writeFile(path.join(mergeDir, "MERGE_HEAD"), `${gitSync(w.repo, "rev-parse", "main")}\n`);
			const rebasing = await w.worktree("landed-rebase");
			await write(rebasing, "landed.ts", "x\n");
			gitSync(rebasing, "add", "landed.ts");
			gitSync(rebasing, "commit", "-q", "-m", "landed");
			gitSync(w.repo, "merge", "--ff-only", "-q", "omp/agent/landed-rebase");
			await write(rebasing, "node_modules/left-pad/index.js", "module.exports = 1;\n");
			await fs.mkdir(path.join(gitSync(rebasing, "rev-parse", "--absolute-git-dir"), "rebase-merge"));

			await w.care(Date.now() + 5 * DAY_MS).run("user");
			expect(await exists(path.join(merging, "node_modules/left-pad/index.js"))).toBe(true);
			expect(await exists(path.join(merging, "out/main/index.js"))).toBe(true);
			expect(w.listed()).toContain(rebasing);
			expect(await exists(path.join(rebasing, "node_modules/left-pad/index.js"))).toBe(true);
			const kept = w.logs.filter(([message]) => message === "kept").map(([, details]) => String(details.reason));
			expect(kept.filter(reason => reason.includes("MERGE_HEAD")).length).toBeGreaterThan(0);
			expect(kept.filter(reason => reason.includes("rebase-merge")).length).toBeGreaterThan(0);
		},
		SLOW,
	);

	it(
		"keeps every worktree and still records the run when the core cannot list the running processes",
		async () => {
			const dir = await w.busyWorktree("no-process-list");
			coreRefuses("disk.processFolders");
			const state = await w.care(undefined, { processFolders: undefined }).run("user");
			expect(state.lastRun?.trigger).toBe("user");
			expect(w.logs.some(([message]) => message === "run")).toBe(true);
			expect(await exists(path.join(w.userData, "disk-care", "state.json"))).toBe(true);
			expect(w.listed()).toContain(dir);
			expect(await exists(path.join(dir, "node_modules"))).toBe(true);
			const kept = w.logs.filter(([message]) => message === "kept").map(([, details]) => details.reason);
			expect(kept).toContain("process check unavailable");
		},
		SLOW,
	);

	it(
		"measures by full walks and records the run when the core cannot open the kept measurement",
		async () => {
			coreRefuses("disk.sizesOpen");
			const state = await w.care().run("user");
			expect(state.usage?.parts.length).toBeGreaterThan(0);
			expect(w.logs.filter(([message]) => message === "usage").map(([, details]) => details.reused)).toEqual([
				false,
			]);
			expect(w.logs.some(([message]) => message === "run")).toBe(true);
			const reopened = w.care();
			await reopened.start();
			expect(reopened.state().lastRun).toEqual(state.lastRun);
			expect(reopened.state().usage).toEqual(state.usage);
		},
		SLOW,
	);

	it("comes due again the next day after a run that failed", async () => {
		vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
		const care = w.care(undefined, { automatic: true });
		const run = vi
			.spyOn(care, "run")
			.mockRejectedValueOnce(new CoreError("timeout", "momo-core did not answer in time"))
			.mockResolvedValue(care.state());
		await care.start();
		await vi.advanceTimersByTimeAsync(DISK_CARE_FIRST_DELAY_MS);
		expect(run).toHaveBeenCalledTimes(1);
		await vi.advanceTimersByTimeAsync(DISK_CARE_INTERVAL_MS);
		expect(run).toHaveBeenCalledTimes(2);
		care.stop();
	});
	it(
		"removes the terminal history of a session that no longer exists, and keeps a live session's",
		async () => {
			const dir = path.join(w.userData, "terminal-history");
			await fs.mkdir(dir, { recursive: true });
			const key = (session: string) => createHash("sha256").update(session).digest("hex").slice(0, 16);
			const record = (session: string) =>
				JSON.stringify({ session, id: "t1", order: 1, cwd: w.repo, exited: false, history: "secret scrollback" });
			const live = path.join(dir, `${key("/sessions/live.jsonl")}-t1.json`);
			const gone = path.join(dir, `${key("/sessions/gone.jsonl")}-t1.json`);
			await fs.writeFile(live, record("/sessions/live.jsonl"));
			await fs.writeFile(gone, record("/sessions/gone.jsonl"));
			// Ten minutes old: past the floor that protects a session the list has not seen yet.
			const old = new Date(Date.now() - 10 * 60_000);
			for (const file of [live, gone]) await fs.utimes(file, old, old);
			// An unreadable session list keeps everything.
			await w.care(undefined, { sessionFiles: async () => null }).run("user");
			expect(await exists(gone)).toBe(true);
			// Review row 36: before the person has seen the automatic cleanup's first preview, nothing goes.
			await w
				.care(undefined, { sessionFiles: async () => ["/sessions/live.jsonl"], sweepsAllowed: async () => false })
				.run("user");
			expect(await exists(gone)).toBe(true);
			const state = await w.care(undefined, { sessionFiles: async () => ["/sessions/live.jsonl"] }).run("user");
			expect(await exists(gone)).toBe(false);
			expect(await exists(live)).toBe(true);
			expect(state.lastRun?.actions.find(action => action.kind === "terminal-history")).toMatchObject({ count: 1 });
		},
		SLOW,
	);
});
