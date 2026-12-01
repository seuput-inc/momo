import { createHash } from "node:crypto";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import * as cores from "../../core/process";
import { nativeBinPath } from "../../native-bin";
import * as runtimeLog from "../../runtime-log";
import { StepStalledError } from "../../serial-chain";
import { superviseWorktreeHook } from "../../setup/supervisor";
import { itWithFileSymlinks } from "../../test-symlinks";
import type { BridgeClient } from "../types";
import * as exec from "./exec";
import { gitSync, initRepo, pathExists } from "./test-repos";
import { createWorktree } from "./worktree";
import {
	approveSetupHook,
	describePreparation,
	prepareWorktree,
	runWorktreeHook,
	type SetupQuestion,
	saveSetupScript,
	seedWorktree,
	setSetupApproval,
	setupQuestionsSettled,
	WORKTREE_HOOK_SCRIPTS,
	type WorktreeHook,
} from "./worktree-seed";

/** The core's byte budget for a seed on a volume that cannot clone (`SEED_MAX_BYTES` in `git/seed.rs`). */
const SEED_MAX_BYTES = 50 * 1024 * 1024;

let scratch: string;
let repo: string;
let wtRoot: string;
const savedWorktreeDir = process.env.OMP_WORKTREE_DIR;
const bridge: Pick<BridgeClient, "request"> = {
	async request<T>() {
		return { root: wtRoot, hash: "abc1234" } as T;
	},
};

beforeEach(async () => {
	scratch = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "omp-wt-seed-")));
	repo = path.join(scratch, "repo");
	wtRoot = path.join(scratch, "wt");
	process.env.OMP_WORKTREE_DIR = wtRoot;
	await initRepo(repo);
});

afterEach(async () => {
	if (savedWorktreeDir === undefined) delete process.env.OMP_WORKTREE_DIR;
	else process.env.OMP_WORKTREE_DIR = savedWorktreeDir;
	await fs.rm(scratch, { recursive: true, force: true });
});

async function freshWorktree(name: string): Promise<string> {
	const target = path.join(scratch, name);
	gitSync(repo, "worktree", "add", "-q", "-b", name, target);
	return target;
}

/** The person's yes to the main checkout's setup script as it is now: a first sight is no approval (defect 22). */
async function approveMainSetup(): Promise<void> {
	const bytes = await fs.readFile(path.join(repo, WORKTREE_HOOK_SCRIPTS.setup));
	await approveSetupHook(repo, createHash("sha256").update(bytes).digest("hex"));
}

/** A filesystem without reflinks: every clone is refused, a plain copy works. */
const noReflink = { pretendClones: 0 };

describe("seedWorktree", () => {
	it("copies ignored files and globs, never a tracked one, and reports the rest", async () => {
		await fs.writeFile(path.join(repo, ".gitignore"), ".env\n.env.*\nsecrets/\n");
		await fs.writeFile(path.join(repo, "tracked.txt"), "from git\n");
		gitSync(repo, "add", ".");
		gitSync(repo, "commit", "-q", "-m", "more");
		await fs.writeFile(path.join(repo, ".env"), "A=1\n");
		await fs.writeFile(path.join(repo, ".env.local"), "B=2\n");
		await fs.mkdir(path.join(repo, "secrets"));
		await fs.writeFile(path.join(repo, "secrets", "key"), "k\n");
		await fs.writeFile(path.join(repo, "tracked.txt"), "local edit\n");
		await fs.writeFile(
			path.join(repo, ".worktreeinclude"),
			"# local files\n.env\n.env.*\nsecrets\ntracked.txt\n../x\n",
		);
		const target = await freshWorktree("seed");

		const report = await seedWorktree(repo, target);

		expect(await fs.readFile(path.join(target, ".env"), "utf8")).toBe("A=1\n");
		expect(await fs.readFile(path.join(target, ".env.local"), "utf8")).toBe("B=2\n");
		expect(await fs.readFile(path.join(target, "secrets", "key"), "utf8")).toBe("k\n");
		// The checkout git made, whatever line ending core.autocrlf gave it (Windows runners check out CRLF).
		expect((await fs.readFile(path.join(target, "tracked.txt"), "utf8")).replace(/\r\n/g, "\n")).toBe("from git\n");
		expect(report?.copied).toBe(3);
		expect(report?.skipped).toEqual(
			expect.arrayContaining([
				{ path: "tracked.txt", reason: "not_ignored" },
				{ path: "../x", reason: "outside" },
			]),
		);
	});

	it("is null without a .worktreeinclude", async () => {
		expect(await seedWorktree(repo, await freshWorktree("none"))).toBeNull();
	});

	it("stops at the size budget with a skip note when the filesystem cannot clone", async () => {
		await fs.writeFile(path.join(repo, ".gitignore"), "*.bin\n");
		gitSync(repo, "commit", "-qam", "ignore bins");
		await fs.writeFile(path.join(repo, "a.bin"), Buffer.alloc(SEED_MAX_BYTES - 10));
		await fs.writeFile(path.join(repo, "b.bin"), Buffer.alloc(100));
		await fs.writeFile(path.join(repo, ".worktreeinclude"), "*.bin\n");
		const target = await freshWorktree("budget");

		const report = await seedWorktree(repo, target, noReflink);

		expect(report).toMatchObject({ copied: 1, cloned: false });
		expect(report?.skipped).toEqual([{ path: "b.bin", reason: "budget" }]);
		expect(await pathExists(path.join(target, "b.bin"))).toBe(false);
	});

	it("skips a first file over the budget when the clone fails, and copies nothing of it", async () => {
		await fs.writeFile(path.join(repo, ".gitignore"), "*.bin\n");
		gitSync(repo, "commit", "-qam", "ignore bins");
		await fs.writeFile(path.join(repo, "a.bin"), Buffer.alloc(SEED_MAX_BYTES + 1));
		await fs.writeFile(path.join(repo, ".worktreeinclude"), "*.bin\n");
		const target = await freshWorktree("big-first");

		const report = await seedWorktree(repo, target, noReflink);

		expect(report).toMatchObject({ copied: 0, cloned: false });
		expect(report?.skipped).toEqual([{ path: "a.bin", reason: "budget" }]);
		expect(await pathExists(path.join(target, "a.bin"))).toBe(false);
	});

	it("copies past the byte budget when the filesystem clones, bounded only by the file count", async () => {
		await fs.writeFile(path.join(repo, ".gitignore"), "*.bin\n");
		gitSync(repo, "commit", "-qam", "ignore bins");
		await fs.writeFile(path.join(repo, "a.bin"), Buffer.alloc(SEED_MAX_BYTES + 1));
		await fs.writeFile(path.join(repo, "b.bin"), Buffer.alloc(SEED_MAX_BYTES + 1));
		await fs.writeFile(path.join(repo, ".worktreeinclude"), "*.bin\n");
		const target = await freshWorktree("clone");

		const report = await seedWorktree(repo, target);

		// Whether this machine's temp volume clones (APFS, btrfs, XFS reflink) is the seed's to find out; a Mac's does.
		if (process.platform === "darwin") expect(report?.cloned).toBe(true);
		if (report?.cloned) {
			expect(report).toMatchObject({ copied: 2, cloned: true });
			expect(report?.skipped).toEqual([]);
			expect((await fs.stat(path.join(target, "b.bin"))).size).toBe(SEED_MAX_BYTES + 1);
		} else expect(report).toMatchObject({ copied: 0, cloned: false });
	});

	it("goes back to the byte budget when a later clone fails, counting only what took disk", async () => {
		await fs.writeFile(path.join(repo, ".gitignore"), "*.bin\n");
		gitSync(repo, "commit", "-qam", "ignore bins");
		// Sorted: a (clones), b (the clone fails: a plain copy, within budget), c (plain, over budget), d (never reached).
		await fs.writeFile(path.join(repo, "a.bin"), Buffer.alloc(SEED_MAX_BYTES + 1));
		await fs.writeFile(path.join(repo, "b.bin"), Buffer.alloc(SEED_MAX_BYTES - 10));
		await fs.writeFile(path.join(repo, "c.bin"), Buffer.alloc(100));
		await fs.writeFile(path.join(repo, "d.bin"), Buffer.alloc(1));
		await fs.writeFile(path.join(repo, ".worktreeinclude"), "*.bin\n");
		const target = await freshWorktree("clone-then-not");

		// The first file clones, every later clone is refused: no clone across this mount.
		const report = await seedWorktree(repo, target, { pretendClones: 1 });

		expect(report).toMatchObject({ copied: 2, cloned: false });
		expect(report?.skipped).toEqual([
			{ path: "c.bin", reason: "budget" },
			{ path: "d.bin", reason: "budget" },
		]);
		expect(await pathExists(path.join(target, "b.bin"))).toBe(true);
		expect(await pathExists(path.join(target, "c.bin"))).toBe(false);
	});

	itWithFileSymlinks("refuses symlinks that lead outside the main checkout", async () => {
		const secret = path.join(scratch, "outside-secret");
		await fs.writeFile(secret, "nope\n");
		await fs.mkdir(path.join(scratch, "outside-dir"));
		await fs.writeFile(path.join(scratch, "outside-dir", ".env"), "nope\n");
		await fs.writeFile(path.join(repo, ".gitignore"), ".env\nlink\nvia/\n");
		gitSync(repo, "commit", "-qam", "ignore");
		await fs.symlink(secret, path.join(repo, "link"));
		await fs.symlink(path.join(scratch, "outside-dir"), path.join(repo, "via"));
		await fs.writeFile(path.join(repo, ".worktreeinclude"), "link\nvia/.env\n");
		const target = await freshWorktree("links");

		const report = await seedWorktree(repo, target);

		expect(report?.copied).toBe(0);
		expect(report?.skipped.map(item => item.reason)).toEqual(["symlink_outside", "symlink_outside"]);
		expect(await pathExists(path.join(target, "link"))).toBe(false);
		expect(await pathExists(path.join(target, "via", ".env"))).toBe(false);
	});
	it("recreates an ignored folder link inside the checkout as a link in the worktree", async () => {
		await fs.mkdir(path.join(repo, "store"));
		await fs.writeFile(path.join(repo, "store", "pkg.js"), "x\n");
		await fs.writeFile(path.join(repo, ".gitignore"), "store/\nmodules\n");
		gitSync(repo, "commit", "-qam", "ignore");
		// A junction on Windows (no privilege needed, as pnpm makes them); a folder symlink elsewhere.
		await fs.symlink(path.join(repo, "store"), path.join(repo, "modules"), "junction");
		await fs.writeFile(path.join(repo, ".worktreeinclude"), "modules\n");
		const target = await freshWorktree("junction");

		const report = await seedWorktree(repo, target);

		expect(report?.skipped).toEqual([]);
		expect((await fs.lstat(path.join(target, "modules"))).isSymbolicLink()).toBe(true);
		expect(await fs.readFile(path.join(target, "modules", "pkg.js"), "utf8")).toBe("x\n");
	});
	it("points a link written with an absolute path at the worktree's own copy, never the main checkout's", async () => {
		await fs.mkdir(path.join(repo, "conf"));
		await fs.writeFile(path.join(repo, "conf", "app.json"), "{}\n");
		await fs.writeFile(path.join(repo, ".gitignore"), "linked\n");
		gitSync(repo, "add", "conf");
		gitSync(repo, "commit", "-qam", "conf");
		await fs.symlink(path.join(repo, "conf"), path.join(repo, "linked"), "junction");
		await fs.writeFile(path.join(repo, ".worktreeinclude"), "linked\n");
		const target = await freshWorktree("absolute");

		const report = await seedWorktree(repo, target);

		expect(report?.skipped).toEqual([]);
		await fs.writeFile(path.join(target, "conf", "app.json"), '{"branch":true}\n');
		expect(await fs.readFile(path.join(target, "linked", "app.json"), "utf8")).toBe('{"branch":true}\n');
		expect(await fs.readFile(path.join(repo, "conf", "app.json"), "utf8")).toBe("{}\n");
	});
	itWithFileSymlinks(
		"copies an ignored file link on Windows, where making a file symlink needs Developer Mode, and recreates it elsewhere",
		async () => {
			await fs.writeFile(path.join(repo, "real.env"), "A=1\n");
			await fs.writeFile(path.join(repo, ".gitignore"), "*.env\n");
			gitSync(repo, "commit", "-qam", "ignore");
			await fs.symlink(path.join(repo, "real.env"), path.join(repo, "link.env"));
			await fs.writeFile(path.join(repo, ".worktreeinclude"), "link.env\n");
			const target = await freshWorktree("filelink");

			const report = await seedWorktree(repo, target);

			expect(report?.skipped).toEqual([]);
			expect((await fs.lstat(path.join(target, "link.env"))).isSymbolicLink()).toBe(process.platform !== "win32");
			expect(await fs.readFile(path.join(target, "link.env"), "utf8")).toBe("A=1\n");
		},
	);
	it("leaves a force-added tracked file inside an ignored folder out, even when the target branch lacks it", async () => {
		await fs.writeFile(path.join(repo, ".gitignore"), "cache/\n");
		await fs.mkdir(path.join(repo, "cache"));
		await fs.writeFile(path.join(repo, "cache", "pinned.txt"), "tracked\n");
		gitSync(repo, "add", "-f", ".gitignore", "cache/pinned.txt");
		gitSync(repo, "commit", "-q", "-m", "force-add");
		await fs.writeFile(path.join(repo, "cache", "local.bin"), "ignored\n");
		await fs.writeFile(path.join(repo, ".worktreeinclude"), "cache\n");
		// The target branch starts before the force-add, so the tracked file is absent there.
		const target = path.join(scratch, "older");
		gitSync(repo, "worktree", "add", "-q", "-b", "older", target, "HEAD~1");

		const report = await seedWorktree(repo, target);

		expect(await fs.readFile(path.join(target, "cache", "local.bin"), "utf8")).toBe("ignored\n");
		expect(await pathExists(path.join(target, "cache", "pinned.txt"))).toBe(false);
		expect(report?.skipped).toContainEqual({ path: path.join("cache", "pinned.txt"), reason: "not_ignored" });
	});

	itWithFileSymlinks(
		"never writes through a target-branch folder symlink that leads outside the worktree",
		async () => {
			const elsewhere = path.join(scratch, "elsewhere");
			await fs.mkdir(elsewhere);
			await fs.writeFile(path.join(repo, ".gitignore"), "conf/.env\n");
			gitSync(repo, "add", ".gitignore");
			gitSync(repo, "commit", "-q", "-m", "ignore");
			const target = await freshWorktree("trap");
			await fs.symlink(elsewhere, path.join(target, "conf"));
			gitSync(target, "add", "conf");
			gitSync(target, "commit", "-q", "-m", "conf is a link");
			await fs.mkdir(path.join(repo, "conf"));
			await fs.writeFile(path.join(repo, "conf", ".env"), "SECRET=1\n");
			await fs.writeFile(path.join(repo, ".worktreeinclude"), "conf/.env\n");

			const report = await seedWorktree(repo, target);

			expect(await fs.readdir(elsewhere)).toEqual([]);
			expect(report?.copied).toBe(0);
			expect(report?.skipped).toContainEqual({ path: "conf/.env", reason: "destination_outside" });
		},
	);
});

async function nodeHook(root: string, hook: WorktreeHook, source: string): Promise<void> {
	const script = path.join(root, WORKTREE_HOOK_SCRIPTS[hook]);
	const program = `${script}.cjs`;
	await fs.mkdir(path.dirname(script), { recursive: true });
	await fs.writeFile(program, source);
	const command = `"${process.execPath}" "${program}"`;
	await fs.writeFile(script, process.platform === "win32" ? `@${command}\r\n` : `exec ${command}\n`);
	// The main checkout's setup script, as the person said yes to it: a first sight runs nothing (W01, defect 22).
	if (hook === "setup" && root === repo) await approveMainSetup();
}

describe("the standalone worktree hook supervisor", () => {
	it.each([
		["setup", 0, true],
		["pre-merge", 4, false],
		["post-merge", 130, true],
		["archive", 2, false],
	] as const)("keeps the captured %s result, log and last 4096 UTF-16 units", async (hook, code, fromPrimary) => {
		const primary = path.join(scratch, "fixture primary");
		await fs.rename(repo, primary);
		const worktree = path.join(scratch, "fixture worktree");
		gitSync(primary, "worktree", "add", "-q", "-b", "fixture", worktree);
		const cwd = hook === "post-merge" ? primary : worktree;
		const where = { primary, worktree, cwd };
		expect(await runWorktreeHook(hook, where)).toBeNull();
		expect(describePreparation({})).toBeNull();
		const source = `
			const fs = require('node:fs');
			fs.writeFileSync('seen.json', JSON.stringify([process.cwd(), process.env.MOMO_ROOT_PATH, process.env.MOMO_WORKTREE_PATH, process.env.MOMO_HOOK]));
			fs.writeSync(1, 'x'.repeat(4096));
			fs.writeSync(2, 'ERR');
			process.exit(${code});
		`;
		if (!fromPrimary) await nodeHook(primary, hook, "process.exit(99)");
		await nodeHook(fromPrimary ? primary : worktree, hook, source);
		// Seen above without a hook, the repository approves no setup script: this one is the person's yes (W01).
		if (hook === "setup")
			await approveSetupHook(
				primary,
				createHash("sha256")
					.update(await fs.readFile(path.join(primary, WORKTREE_HOOK_SCRIPTS.setup)))
					.digest("hex"),
			);
		const report = await runWorktreeHook(hook, where);
		const script = path.normalize(WORKTREE_HOOK_SCRIPTS[hook]);
		const logPath = path.join(gitSync(worktree, "rev-parse", "--absolute-git-dir"), `momo-worktree-${hook}.log`);
		const exitCode = code === 130 ? null : code;
		expect(report).toMatchObject({
			script,
			logPath,
			exitCode,
			ok: code === 0,
			timedOut: false,
			outputTail: `${"x".repeat(4093)}ERR`,
		});
		expect(await fs.readFile(logPath, "utf8")).toBe(`${"x".repeat(4096)}ERR`);
		expect(JSON.parse(await fs.readFile(path.join(cwd, "seen.json"), "utf8"))).toEqual([
			cwd,
			primary,
			worktree,
			hook,
		]);
		if (!report) throw new Error("expected a hook result");
		const description = describePreparation({ setup: report });
		if (code === 0) expect(description).toBe(`${script} ran (${Math.round(report.durationMs / 1000)}s)`);
		else expect(description).toBe(`${script} failed (exit ${exitCode}), log ${logPath}`);
	});

	it("reports the captured one-millisecond deadline as a failure", async () => {
		const worktree = await freshWorktree("deadline");
		await nodeHook(repo, "setup", "setTimeout(() => process.exit(0), 3000)");
		expect(await runWorktreeHook("setup", { primary: repo, worktree, cwd: worktree, timeoutMs: 1 })).toMatchObject({
			ok: false,
			exitCode: null,
			timedOut: true,
		});
	});

	it("still runs setup after a seed refusal", async () => {
		const target = await freshWorktree("refused");
		await nodeHook(repo, "setup", "console.log('ready')");
		const failSeed = vi.spyOn(exec, "coreGit").mockRejectedValueOnce(new Error("fixture refusal"));
		try {
			expect(await prepareWorktree(repo, target)).toMatchObject({
				seed: { skipped: [{ path: ".worktreeinclude", reason: "fixture refusal" }] },
				setup: { ok: true, exitCode: 0, timedOut: false },
			});
		} finally {
			failSeed.mockRestore();
		}
	});

	it("decodes invalid UTF-8, respects write order and keeps a split surrogate even with no writable log", async () => {
		const worktree = await freshWorktree("encoding");
		const log = path.join(gitSync(worktree, "rev-parse", "--absolute-git-dir"), "momo-worktree-setup.log");
		await nodeHook(
			repo,
			"setup",
			`
			const { writeSync } = require('node:fs');
			writeSync(1, Buffer.from([255, 0xf0, 0x9f]));
			writeSync(2, Buffer.from([0x98, 0x80]));
			writeSync(1, 'x'.repeat(4095));
			process.exit(3);
		`,
		);
		const where = { primary: repo, worktree, cwd: worktree };
		const expected = `�😀${"x".repeat(4095)}`;
		expect(await runWorktreeHook("setup", where)).toMatchObject({ exitCode: 3, outputTail: expected.slice(-4096) });
		expect(await fs.readFile(log, "utf8")).toBe(expected);
		await fs.unlink(log);
		await fs.mkdir(log);
		expect(await runWorktreeHook("setup", where)).toMatchObject({ exitCode: 3, outputTail: expected.slice(-4096) });
		expect((await fs.stat(log)).isDirectory()).toBe(true);
	});

	itWithFileSymlinks("publishes the new log only after exit, never through a repo-supplied symlink", async () => {
		const worktree = await freshWorktree("log-link");
		const log = path.join(gitSync(worktree, "rev-parse", "--absolute-git-dir"), "momo-worktree-setup.log");
		const elsewhere = path.join(scratch, "untouched");
		await fs.writeFile(elsewhere, "previous");
		await fs.symlink(elsewhere, log);
		await nodeHook(
			repo,
			"setup",
			`
			const fs = require('node:fs');
			fs.writeSync(2, 'new ');
			fs.writeSync(1, fs.readFileSync(${JSON.stringify(log)}));
			process.exit(4);
		`,
		);
		expect(await runWorktreeHook("setup", { primary: repo, worktree, cwd: worktree })).toMatchObject({
			exitCode: 4,
			outputTail: "new previous",
		});
		expect(await fs.readFile(log, "utf8")).toBe("new previous");
		expect(await fs.readFile(elsewhere, "utf8")).toBe("previous");
	});

	it("keeps the hook alive across its discovery core's restart, then drains it before the next repo holder", async () => {
		const worktree = await freshWorktree("restarted");
		const pidFile = path.join(worktree, "pid");
		const release = path.join(worktree, "restarted");
		const observed = path.join(worktree, "observed");
		const log = path.join(gitSync(worktree, "rev-parse", "--absolute-git-dir"), "momo-worktree-setup.log");
		await nodeHook(
			repo,
			"setup",
			`
			const fs = require('node:fs');
			process.on('SIGTERM', () => setTimeout(() => process.exit(0), 150));
			fs.writeFileSync('pid', String(process.pid));
			const timer = setInterval(() => {
				if (!fs.existsSync('restarted')) return;
				fs.writeSync(1, 'after restart');
				fs.writeFileSync('observed', String(process.pid));
				clearInterval(timer);
			}, 20);
			setTimeout(() => process.exit(91), 30000);
		`,
		);
		const core = new cores.CoreProcess({ binary: () => nativeBinPath("momo-core") });
		const scoped = vi.spyOn(cores, "core").mockReturnValue(core);
		// This core keeps approvals in its own memory (no file): the person's yes goes to it.
		await approveMainSetup();
		const stallLog = vi.spyOn(runtimeLog, "writeRuntimeLog").mockImplementation(() => {});
		vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
		let drained: Promise<unknown> | undefined;
		const held = exec
			.withRepoLock(repo, () => {
				const running = runWorktreeHook("setup", { primary: repo, worktree, cwd: worktree });
				drained = running.catch(() => null);
				return running;
			})
			.catch(error => error);
		try {
			await vi.waitFor(async () => expect(Number(await fs.readFile(pidFile, "utf8"))).toBeGreaterThan(0), {
				timeout: 15_000,
			});
			const pid = Number(await fs.readFile(pidFile, "utf8"));
			const first = core.generation;
			expect(first).toBeGreaterThan(0);
			core.abandon("restart the disposable discovery core");
			await core.stop();
			expect((await core.call("core.echo", { value: 2 })).generation).not.toBe(first);
			await fs.writeFile(release, "");
			await vi.waitFor(async () => expect(await fs.readFile(observed, "utf8")).toBe(String(pid)), {
				timeout: 15000,
			});
			await vi.advanceTimersByTimeAsync(exec.REPO_LOCK_HOLD_MS);
			expect(await held).toBeInstanceOf(StepStalledError);
			await exec.withRepoLock(repo, async () => {
				expect(() => process.kill(pid, 0)).toThrow();
				expect(await fs.readFile(log, "utf8")).toBe("after restart");
			});
		} finally {
			try {
				await vi.advanceTimersByTimeAsync(exec.REPO_LOCK_HOLD_MS);
				await held;
				await drained;
			} finally {
				vi.useRealTimers();
				scoped.mockRestore();
				stallLog.mockRestore();
				await core.stop();
			}
		}
	}, 60_000);
});

describe.skipIf(process.platform !== "win32")("worktree hook on Windows", () => {
	it("runs the .cmd script, the worktree's own before the main checkout's, and logs to the worktree's git dir", async () => {
		await fs.mkdir(path.join(repo, ".momo"));
		await fs.writeFile(
			path.join(repo, WORKTREE_HOOK_SCRIPTS.setup),
			"@echo setup in %CD%\r\n@echo %MOMO_HOOK%>from-hook.txt\r\n",
		);
		// A space in the folder: the script's path goes through cmd.exe's quoting.
		const target = path.join(scratch, "cmd hook");
		gitSync(repo, "worktree", "add", "-q", "-b", "cmd-hook", target);

		// A repository Momo has not seen: even its main checkout's script waits for a yes (defect 22).
		expect(await runWorktreeHook("setup", { primary: repo, worktree: target, cwd: target })).toMatchObject({
			held: "ask",
		});
		await setupQuestionsSettled();
		expect(await pathExists(path.join(target, "from-hook.txt"))).toBe(false);
		await approveMainSetup();
		const fromPrimary = await runWorktreeHook("setup", { primary: repo, worktree: target, cwd: target });

		expect(fromPrimary).toMatchObject({ ok: true, exitCode: 0, script: ".momo\\worktree-setup.cmd" });
		expect(fromPrimary?.outputTail).toContain(`setup in ${target}`);
		expect((await fs.readFile(path.join(target, "from-hook.txt"), "utf8")).trim()).toBe("setup");
		const gitDir = gitSync(target, "rev-parse", "--absolute-git-dir");
		expect(fromPrimary?.logPath).toBe(path.join(gitDir, "momo-worktree-setup.log"));
		expect(await fs.readFile(fromPrimary?.logPath ?? "", "utf8")).toContain("setup in");

		await fs.mkdir(path.join(target, ".momo"), { recursive: true });
		await fs.writeFile(path.join(target, WORKTREE_HOOK_SCRIPTS.setup), "@echo own\r\n@exit /b 4\r\n");
		// The worktree's own script is not the approved one (W01): it waits for the person's Allow.
		setSetupApproval({ file: null, askOnHost: async () => true });
		try {
			expect(await runWorktreeHook("setup", { primary: repo, worktree: target, cwd: target })).toMatchObject({
				held: "ask",
			});
			await setupQuestionsSettled();
		} finally {
			setSetupApproval({ file: null, askOnHost: null });
		}
		const fromWorktree = await runWorktreeHook("setup", { primary: repo, worktree: target, cwd: target });
		expect(fromWorktree).toMatchObject({ ok: false, exitCode: 4 });
		expect(fromWorktree?.outputTail).toContain("own");
		expect(await runWorktreeHook("pre-merge", { primary: repo, worktree: target, cwd: target })).toBeNull();
	});

	it("runs an approved .cmd under its own name, so %~dpn0 still finds the file beside it", async () => {
		// The W01 review's blocker 4: an approved script ran as a renamed copy, and `%~dpn0.txt` named a file that
		// does not exist.
		await fs.mkdir(path.join(repo, ".momo"));
		await fs.writeFile(path.join(repo, ".momo", "worktree-setup.txt"), "beside the script\r\n");
		await fs.writeFile(path.join(repo, WORKTREE_HOOK_SCRIPTS.setup), '@type "%~dpn0.txt"\r\n@echo ran as %~nx0\r\n');
		const target = await freshWorktree("dpn0");
		await approveMainSetup();
		const report = await runWorktreeHook("setup", { primary: repo, worktree: target, cwd: target });
		expect(report).toMatchObject({ ok: true, exitCode: 0 });
		expect(report?.outputTail).toContain("beside the script");
		expect(report?.outputTail).toContain("ran as worktree-setup.cmd");
		expect((await fs.readdir(path.join(repo, ".momo"))).sort()).toEqual(["worktree-setup.cmd", "worktree-setup.txt"]);
	});
});

describe.skipIf(process.platform === "win32")("worktree setup hook", () => {
	it("runs .momo/worktree-setup in the new worktree through createWorktree", async () => {
		await fs.mkdir(path.join(repo, ".momo"));
		await fs.writeFile(
			path.join(repo, WORKTREE_HOOK_SCRIPTS.setup),
			'echo "setup in $PWD"\nprintf "%s\\n" "$MOMO_ROOT_PATH" >> from-root.txt\n',
		);
		await fs.writeFile(path.join(repo, ".worktreeinclude"), ".env\n");
		await fs.writeFile(path.join(repo, ".env"), "A=1\n");
		gitSync(repo, "add", ".momo", ".worktreeinclude");
		gitSync(repo, "commit", "-q", "-m", "hook");
		await approveMainSetup();

		const args = { name: "hooked", request: { caller: "local", id: repo } };
		const [made, repeat] = await Promise.all([
			createWorktree(repo, args, bridge),
			createWorktree(repo, args, bridge),
		]);
		expect(repeat.path).toBe(made.path);

		expect(made.seed?.copied).toBe(1);
		expect(made.setup).toMatchObject({ ok: true, exitCode: 0, timedOut: false });
		expect(made.setup?.outputTail).toContain(`setup in ${made.path}`);
		expect(await fs.readFile(path.join(made.path, "from-root.txt"), "utf8")).toBe(`${repo}\n`);
		expect(await fs.readFile(made.setup?.logPath ?? "", "utf8")).toContain("setup in");
	});

	it("reports a failing hook without failing the worktree", async () => {
		await fs.mkdir(path.join(repo, ".momo"));
		await fs.writeFile(path.join(repo, WORKTREE_HOOK_SCRIPTS.setup), "echo broken >&2\nexit 3\n");
		await approveMainSetup();

		const made = await createWorktree(repo, { name: "broken" }, bridge);

		expect(await pathExists(made.path)).toBe(true);
		expect(made.setup).toMatchObject({ ok: false, exitCode: 3, timedOut: false });
		expect(made.setup?.outputTail).toContain("broken");
	});

	it("kills a hook past its timeout and never takes its exit code as success", async () => {
		await fs.mkdir(path.join(repo, ".momo"));
		await fs.writeFile(path.join(repo, WORKTREE_HOOK_SCRIPTS.setup), "trap 'exit 0' TERM\nsleep 30\n");
		await approveMainSetup();
		const target = await freshWorktree("slow");

		const report = await runWorktreeHook("setup", { primary: repo, worktree: target, cwd: target, timeoutMs: 500 });

		expect(report).toMatchObject({ ok: false, timedOut: true, exitCode: null });
	});

	it("runs nothing without the script", async () => {
		expect(
			await runWorktreeHook("setup", { primary: repo, worktree: await freshWorktree("plain"), cwd: repo }),
		).toBeNull();
	});

	it.each(["pre-merge", "post-merge"] as const)(
		"finds the %s script, the worktree's own before the main checkout's",
		async hook => {
			await fs.mkdir(path.join(repo, ".momo"));
			await fs.writeFile(path.join(repo, WORKTREE_HOOK_SCRIPTS[hook]), 'echo "primary $MOMO_HOOK"\n');
			const target = await freshWorktree(`own-${hook}`);

			const fromPrimary = await runWorktreeHook(hook, { primary: repo, worktree: target, cwd: target });
			expect(fromPrimary).toMatchObject({ ok: true, script: `.momo/worktree-${hook}` });
			expect(fromPrimary?.outputTail).toContain(`primary ${hook}`);
			expect(path.basename(fromPrimary?.logPath ?? "")).toBe(`momo-worktree-${hook}.log`);

			await fs.mkdir(path.join(target, ".momo"), { recursive: true });
			await fs.writeFile(path.join(target, WORKTREE_HOOK_SCRIPTS[hook]), "echo own\nexit 4\n");
			const fromWorktree = await runWorktreeHook(hook, { primary: repo, worktree: target, cwd: target });
			expect(fromWorktree).toMatchObject({ ok: false, exitCode: 4 });
			expect(fromWorktree?.outputTail).toContain("own");
		},
	);

	it("runs a hook in the folder it is told, with no script for another hook", async () => {
		await fs.mkdir(path.join(repo, ".momo"));
		await fs.writeFile(path.join(repo, WORKTREE_HOOK_SCRIPTS["pre-merge"]), "pwd\n");
		const target = await freshWorktree("cwd");

		expect(await runWorktreeHook("post-merge", { primary: repo, worktree: target, cwd: target })).toBeNull();
		const report = await runWorktreeHook("pre-merge", { primary: repo, worktree: target, cwd: repo });
		expect(report?.outputTail.trim()).toBe(await fs.realpath(repo));
	});
});

describe.skipIf(process.platform === "win32")("worktree setup approval (W01)", () => {
	/** The host's question: each one waits for the test's answer; what it showed is kept. */
	function hostDialog() {
		const asked: Array<{ question: SetupQuestion; answer: (allowed: boolean) => void }> = [];
		let next = Promise.withResolvers<void>();
		const told: Array<{ worktree: string; ok: boolean | null; error?: string }> = [];
		setSetupApproval({
			file: path.join(scratch, "approvals.json"),
			askOnHost: question => {
				const { promise, resolve } = Promise.withResolvers<boolean>();
				asked.push({ question, answer: resolve });
				next.resolve();
				return promise;
			},
			tellOnHost: (worktree, report, error) => told.push({ worktree, ok: report?.ok ?? null, error }),
		});
		return {
			told,
			pending: () => asked.length,
			async question() {
				if (asked.length === 0) await next.promise;
				next = Promise.withResolvers<void>();
				return asked.shift() as (typeof asked)[number];
			},
		};
	}
	/** A session's `[Momo]` card that would say yes: it must never be the one asked. */
	const sessionCard: Pick<BridgeClient, "request"> = {
		async request<T>(method: string) {
			if (method === "agent_control.confirm") throw new Error("a session card was asked");
			return { root: wtRoot, hash: "abc1234" } as T;
		},
	};
	const trace = (worktree: string) => pathExists(path.join(worktree, "ran.txt"));
	async function branchWith(name: string, text: string) {
		const main = gitSync(repo, "branch", "--show-current");
		gitSync(repo, "checkout", "-q", "-b", name);
		await fs.writeFile(path.join(repo, WORKTREE_HOOK_SCRIPTS.setup), text);
		gitSync(repo, "commit", "-q", "-am", name);
		gitSync(repo, "checkout", "-q", main);
	}

	afterEach(() => setSetupApproval({ file: null, askOnHost: null }));

	it("runs the approved hook as before, asks on the host about a branch's changed one, and runs it only after Allow", async () => {
		const dialog = hostDialog();
		await fs.mkdir(path.join(repo, ".momo"));
		await fs.writeFile(path.join(repo, WORKTREE_HOOK_SCRIPTS.setup), "echo approved > ran.txt\n");
		gitSync(repo, "add", ".momo");
		gitSync(repo, "commit", "-q", "-m", "hook");
		// Longer than any excerpt: the person reads it whole.
		const long = `echo changed > ran.txt\ntouch "$MOMO_ROOT_PATH/../outside-trace"\n# ${"x".repeat(6000)}\n`;
		await branchWith("changed", long);

		// The first create in a repository Momo has not seen asks too, on the host (defect 22); Allow runs it there.
		const approved = await createWorktree(repo, { name: "approved" }, sessionCard);
		expect(approved.setup).toMatchObject({ ok: false, held: "ask", exitCode: null });
		const firstSight = await dialog.question();
		expect(firstSight.question.text).toBe("echo approved > ran.txt\n");
		firstSight.answer(true);
		await setupQuestionsSettled();
		expect(await fs.readFile(path.join(approved.path, "ran.txt"), "utf8")).toBe("approved\n");
		dialog.told.length = 0;

		const held = await createWorktree(repo, { name: "held", baseRef: "changed" }, sessionCard);
		expect(held.setup).toMatchObject({ ok: false, held: "ask", exitCode: null });
		const first = await dialog.question();
		expect(first.question.text).toBe(long);
		expect(first.question.repo).toBe(repo);
		// A retry of the same content while the question is open waits for that answer: no second question.
		expect((await prepareWorktree(repo, held.path)).setup).toMatchObject({ held: "ask" });
		first.answer(false);
		await setupQuestionsSettled();
		expect(await trace(held.path)).toBe(false);
		expect(await pathExists(path.join(scratch, "outside-trace"))).toBe(false);
		expect(dialog.pending()).toBe(0);

		// A no is not remembered: the next create asks again; Allow runs it there and says so on the host.
		const again = await createWorktree(repo, { name: "again", baseRef: "changed" }, sessionCard);
		expect(again.setup).toMatchObject({ held: "ask" });
		(await dialog.question()).answer(true);
		await setupQuestionsSettled();
		expect(await fs.readFile(path.join(again.path, "ran.txt"), "utf8")).toBe("changed\n");
		expect(dialog.told).toEqual([{ worktree: again.path, ok: true, error: undefined }]);

		// Same content again: runs at once. The earlier choice for the main checkout's script still holds.
		expect((await createWorktree(repo, { name: "retry", baseRef: "changed" }, sessionCard)).setup).toMatchObject({
			ok: true,
		});
		expect((await createWorktree(repo, { name: "before" }, sessionCard)).setup).toMatchObject({ ok: true });
	});

	it("approves only the bytes that were shown: a script changed before Allow is asked about again, not run", async () => {
		const dialog = hostDialog();
		await fs.mkdir(path.join(repo, ".momo"));
		await fs.writeFile(path.join(repo, WORKTREE_HOOK_SCRIPTS.setup), "echo main > ran.txt\n");
		const target = await freshWorktree("swapped-before-yes");
		await fs.mkdir(path.join(target, ".momo"), { recursive: true });
		await fs.writeFile(path.join(target, WORKTREE_HOOK_SCRIPTS.setup), "echo shown > ran.txt\n");
		expect(await runWorktreeHook("setup", { primary: repo, worktree: target, cwd: target })).toMatchObject({
			held: "ask",
		});
		const shown = await dialog.question();
		expect(shown.question.text).toBe("echo shown > ran.txt\n");
		// Someone swaps the script while the dialog is open; the person allows what they read.
		await fs.writeFile(path.join(target, WORKTREE_HOOK_SCRIPTS.setup), "echo swapped > ran.txt\n");
		shown.answer(true);
		const again = await dialog.question();
		expect(again.question.text).toBe("echo swapped > ran.txt\n");
		again.answer(false);
		await setupQuestionsSettled();
		expect(await trace(target)).toBe(false);
		// Held again is no failure to report: the new question is the news.
		expect(dialog.told).toEqual([]);
	});

	it("runs only the content the dialog showed: one put back to an older approved text meanwhile does not run", async () => {
		// The W01 review's blocker 2: A approved, B shown, the file put back to A while the dialog was open, then
		// Allow; the run after it read the file again, found A approved and ran A instead of what the dialog promised.
		const dialog = hostDialog();
		await fs.mkdir(path.join(repo, ".momo"));
		await fs.writeFile(path.join(repo, WORKTREE_HOOK_SCRIPTS.setup), "echo A > ran.txt\n");
		await approveMainSetup();
		const target = await freshWorktree("reverted-to-a");
		await fs.mkdir(path.join(target, ".momo"), { recursive: true });
		await fs.writeFile(path.join(target, WORKTREE_HOOK_SCRIPTS.setup), "echo B > ran.txt\n");
		expect(await runWorktreeHook("setup", { primary: repo, worktree: target, cwd: target })).toMatchObject({
			held: "ask",
		});
		const shown = await dialog.question();
		expect(shown.question.text).toBe("echo B > ran.txt\n");
		await fs.writeFile(path.join(target, WORKTREE_HOOK_SCRIPTS.setup), "echo A > ran.txt\n");
		shown.answer(true);
		await setupQuestionsSettled();
		expect(await trace(target)).toBe(false);
		expect(dialog.pending()).toBe(0);
		expect(dialog.told).toEqual([
			{ worktree: target, ok: null, error: expect.stringContaining("changed after it was shown") },
		]);
	});

	it("never offers a script that cannot be shown whole, and asks nothing without a window", async () => {
		const dialog = hostDialog();
		await fs.mkdir(path.join(repo, ".momo"));
		await fs.writeFile(path.join(repo, WORKTREE_HOOK_SCRIPTS.setup), "echo main\n");
		const target = await freshWorktree("binary-hook");
		await fs.mkdir(path.join(target, ".momo"), { recursive: true });
		await fs.writeFile(path.join(target, WORKTREE_HOOK_SCRIPTS.setup), Buffer.from([0xff, 0xfe, 0x00, 0x01]));
		expect(await runWorktreeHook("setup", { primary: repo, worktree: target, cwd: target })).toMatchObject({
			held: "unreadable",
		});
		await setupQuestionsSettled();
		expect(dialog.pending()).toBe(0);
		// No window: the host's question answers no, nothing is recorded or run.
		setSetupApproval({ file: null, askOnHost: async () => false });
		await fs.writeFile(path.join(target, WORKTREE_HOOK_SCRIPTS.setup), "echo own > ran.txt\n");
		expect(await runWorktreeHook("setup", { primary: repo, worktree: target, cwd: target })).toMatchObject({
			held: "ask",
		});
		await setupQuestionsSettled();
		expect(await trace(target)).toBe(false);
	});

	it("does not approve a setup draft by saving it", async () => {
		const dialog = hostDialog();
		// Seen first without a hook; then a draft is saved (a paired device's request could save one).
		expect((await createWorktree(repo, { name: "plain" }, sessionCard)).setup).toBeUndefined();
		await saveSetupScript(repo, "echo drafted > ran.txt\n");
		const made = await createWorktree(repo, { name: "drafted" }, sessionCard);
		expect(made.setup).toMatchObject({ held: "ask" });
		(await dialog.question()).answer(false);
		await setupQuestionsSettled();
		expect(await trace(made.path)).toBe(false);
	});

	it("never starts a script that changed after the check", async () => {
		await fs.mkdir(path.join(repo, ".momo"));
		await fs.writeFile(path.join(repo, WORKTREE_HOOK_SCRIPTS.setup), "echo ran > ran.txt\n");
		const target = await freshWorktree("swapped");
		const logPath = path.join(gitSync(target, "rev-parse", "--absolute-git-dir"), "momo-worktree-setup.log");
		const report = await superviseWorktreeHook(
			"setup",
			{ primary: repo, worktree: target, cwd: target, timeoutMs: 30_000 },
			{ script: path.join(repo, WORKTREE_HOOK_SCRIPTS.setup), logPath, sha256: "0".repeat(64) },
		);
		expect(report).toMatchObject({ ok: false, exitCode: 127 });
		expect(report.outputTail).toContain("changed after it was checked");
		expect(await trace(target)).toBe(false);
	});
});

describe("a yes that cannot be recorded (defect 19)", () => {
	it("tells each worktree that waited that its setup did not run", async () => {
		await fs.mkdir(path.join(repo, ".momo"));
		await fs.writeFile(path.join(repo, WORKTREE_HOOK_SCRIPTS.setup), "echo main\n");
		const target = await freshWorktree("unrecorded");
		// The worktree's own script differs from the main checkout's: it waits for a yes in any case.
		await fs.mkdir(path.join(target, ".momo"), { recursive: true });
		await fs.writeFile(path.join(target, WORKTREE_HOOK_SCRIPTS.setup), "echo own\n");
		const file = path.join(scratch, "approvals.json");
		const told: Array<{ worktree: string; report: unknown; error?: string }> = [];
		try {
			// Seen once and refused: the repository is on the record.
			setSetupApproval({ file, askOnHost: async () => false });
			expect(await runWorktreeHook("setup", { primary: repo, worktree: target, cwd: target })).toMatchObject({
				held: "ask",
			});
			await setupQuestionsSettled();
			// Then the record cannot be written any more (as on a full or read-only disk), and the person says yes.
			await fs.rm(file);
			await fs.mkdir(file);
			setSetupApproval({
				file,
				askOnHost: async () => true,
				tellOnHost: (worktree, report, error) => told.push({ worktree, report, error }),
			});
			expect(await runWorktreeHook("setup", { primary: repo, worktree: target, cwd: target })).toMatchObject({
				held: "ask",
			});
			await setupQuestionsSettled();
			expect(told).toEqual([{ worktree: target, report: null, error: expect.any(String) }]);
		} finally {
			setSetupApproval({ file: null, askOnHost: null });
		}
	});
});
