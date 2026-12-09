import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, beforeAll, describe, expect, it } from "vitest";
import { core, stopCore } from "../../core/process";
import { nativeBinPath } from "../../native-bin";
import { repoRoot } from "./changes";
import { developerGit, ghText, gitRunner, ownEnv, resolveBin } from "./exec";

const made: string[] = [];
// The core binary is staged (which runs bun) before a case points PATH where no bun is.
beforeAll(() => {
	nativeBinPath("momo-core");
});
const savedEnv = { PATH: process.env.PATH, SHELL: process.env.SHELL };
afterEach(async () => {
	delete process.env.DEVELOPER_DIR;
	delete process.env.MOMO_TEST_BREW_DIRS;
	process.env.PATH = savedEnv.PATH;
	process.env.SHELL = savedEnv.SHELL;
	await stopCore();
	await Promise.all(made.splice(0).map(dir => fs.rm(dir, { recursive: true, force: true })));
});

async function tempDir(prefix: string): Promise<string> {
	const dir = await fs.mkdtemp(path.join(os.tmpdir(), prefix));
	made.push(dir);
	return dir;
}

/** A developer dir whose git answers a root lookup even outside a repository. */
async function fakeDeveloperDir(): Promise<string> {
	const dir = await tempDir("omp-developer-dir-");
	await fs.mkdir(path.join(dir, "usr", "bin"), { recursive: true });
	await fs.writeFile(path.join(dir, "usr", "bin", "git"), "#!/bin/sh\npwd -P\n", { mode: 0o755 });
	return dir;
}

describe.skipIf(process.platform === "win32")("resolveBin", () => {
	it("finds a gh that lands on PATH after an earlier lookup missed it (setup installed it while the app ran)", async () => {
		const before = await tempDir("omp-path-before-");
		const managed = await tempDir("omp-path-managed-");
		// A login shell whose PATH holds no gh, so the user's own gh never answers. No system dir is on it either:
		// a runner's /usr/bin/gh (GitHub's Linux images ship one) would answer before setup does. `env` is the
		// one system binary the probe needs.
		await fs.symlink("/usr/bin/env", path.join(before, "env"));
		const shell = path.join(before, "fake-shell");
		await fs.writeFile(shell, `#!/bin/sh\nexec /usr/bin/env -i PATH=${before} /bin/sh -c "$2"\n`, { mode: 0o755 });
		process.env.SHELL = shell;
		// Not the developer's own Homebrew: a brew-installed gh would answer before setup does.
		process.env.MOMO_TEST_BREW_DIRS = "";
		process.env.PATH = before;
		await stopCore();
		expect(await resolveBin("gh")).toBeNull();

		// A gh that lands on a PATH dir after the first lookup missed it: the core, started again on the new PATH
		// (it inherits main's environment at each start, its login-shell probe with it), finds it.
		await fs.writeFile(path.join(managed, "gh"), "#!/bin/sh\necho gh\n", { mode: 0o755 });
		process.env.PATH = `${process.env.PATH}:${managed}`;
		await stopCore();
		expect(await resolveBin("gh")).toBe(path.join(managed, "gh"));
	});
});

it("lays a process's own variables over the core's spawn environment, keeping host GitHub settings and control discovery and stripping private test switches", async () => {
	const own = ownEnv({ GH_CONFIG_DIR: "/host/gh", MOMO_CLI_COMMAND: "momo", MOMO_TEST_GIT: "private" });
	const env = (await core().call<Record<string, string>>("tools.spawnEnvOver", { env: own })).result;
	expect(env.GIT_OPTIONAL_LOCKS).toBe("0");
	expect(env.PATH).toBeTruthy();
	expect(env.GH_CONFIG_DIR).toBe("/host/gh");
	expect(env.MOMO_CLI_COMMAND).toBe("momo");
	expect(env).not.toHaveProperty("MOMO_TEST_GIT");
});

describe("core spawn failures", () => {
	it("names a working folder that does not exist instead of the program's ENOENT", async () => {
		const gone = path.join(await tempDir("omp-exec-cwd-"), "gone");
		await expect(ghText(gone, process.execPath, ["--version"])).rejects.toMatchObject({
			code: "spawn_failed",
			message: `working folder ${gone} does not exist`,
		});
	});

	it.skipIf(process.platform === "win32" || process.getuid?.() === 0)(
		"keeps the spawn's own error for a working folder it may not enter, and still rejects",
		async () => {
			const locked = path.join(await tempDir("omp-exec-cwd-"), "locked");
			await fs.mkdir(path.join(locked, "inner"), { recursive: true });
			await fs.chmod(locked, 0o000);
			try {
				await expect(ghText(path.join(locked, "inner"), process.execPath, ["--version"])).rejects.toMatchObject({
					code: "spawn_failed",
					message: `spawn ${process.execPath} EACCES`,
				});
			} finally {
				await fs.chmod(locked, 0o700);
			}
		},
	);
});

describe("the git GUI git calls run", () => {
	it("names the developer dir's git, and nothing for a dir without one", async () => {
		const dir = await fakeDeveloperDir();
		expect(developerGit(`${dir}\n`)).toBe(path.join(dir, "usr", "bin", "git"));
		expect(developerGit(path.join(dir, "usr"))).toBeNull();
		expect(developerGit("")).toBeNull();
		expect(developerGit(null)).toBeNull();
	});

	it.skipIf(process.platform !== "darwin")(
		"runs the developer git instead of macOS's /usr/bin/git trampoline",
		async ctx => {
			if ((await resolveBin("git")) !== "/usr/bin/git") ctx.skip();
			const dir = await fakeDeveloperDir();
			process.env.DEVELOPER_DIR = dir;
			expect((await gitRunner()).bin).toBe(path.join(dir, "usr", "bin", "git"));
			const cwd = await tempDir("omp-git-cwd-");
			expect(await repoRoot(cwd)).toBe(await fs.realpath(cwd));
		},
	);
});
