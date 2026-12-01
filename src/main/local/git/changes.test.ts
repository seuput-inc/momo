import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { StepStalledError } from "../../serial-chain";
import {
	getGitChanges,
	getGitDiff,
	getGitFingerprint,
	getGitStatus,
	getGitSubmodule,
	getGitSubmoduleDiff,
} from "./changes";
import { REPO_LOCK_HOLD_MS, withRepoLock } from "./exec";
import { gitSync, initRepo } from "./test-repos";

let root: string;
beforeEach(async () => {
	root = await fs.mkdtemp(path.join(os.tmpdir(), "omp-change-counts-"));
	await initRepo(root);
});
afterEach(async () => {
	await fs.rm(root, { recursive: true, force: true });
});

describe("checkout numstat", () => {
	it("counts net HEAD changes, including staged and unstaged lines, without inventing untracked or binary counts", async () => {
		await fs.writeFile(path.join(root, "README.md"), "hello\nstaged\n");
		await fs.writeFile(path.join(root, "binary.dat"), Buffer.from([0, 1]));
		gitSync(root, "add", ".");
		await fs.writeFile(path.join(root, "README.md"), "hello\nstaged\nunstaged\n");
		await fs.writeFile(path.join(root, "new.txt"), "new\n");
		const { files } = await getGitChanges(root);
		expect(files.find(file => file.path === "README.md")).toMatchObject({ added: 2, removed: 0 });
		expect(files.find(file => file.path === "new.txt")).not.toHaveProperty("added");
		expect(files.find(file => file.path === "binary.dat")).not.toHaveProperty("added");
	});
	it("preserves renamed paths and their modification counts", async () => {
		await fs.writeFile(path.join(root, "old name.txt"), "one\ntwo\nthree\nfour\nfive\nsix\n");
		gitSync(root, "add", ".");
		gitSync(root, "commit", "-qm", "rename base");
		gitSync(root, "mv", "old name.txt", "new name.txt");
		await fs.appendFile(path.join(root, "new name.txt"), "seven\n");
		const { files } = await getGitChanges(root);
		expect(files).toEqual([
			expect.objectContaining({ path: "new name.txt", oldPath: "old name.txt", added: 1, removed: 0 }),
		]);
	});
});

describe("submodules in the changes (core git/submodule.rs)", () => {
	it("tells a moved pointer from dirty files inside, and reads each one's files and diffs", async () => {
		const lib = await fs.mkdtemp(path.join(os.tmpdir(), "omp-change-sub-"));
		try {
			await initRepo(lib);
			await fs.writeFile(path.join(lib, "b.txt"), "b\n");
			gitSync(lib, "add", ".");
			gitSync(lib, "commit", "-qm", "two");
			const [older, newer] = [gitSync(lib, "rev-parse", "HEAD~1"), gitSync(lib, "rev-parse", "HEAD")];
			const url = lib.replaceAll("\\", "/");
			gitSync(root, "-c", "protocol.file.allow=always", "submodule", "add", "-q", url, "libs/lib");
			gitSync(root, "-c", "protocol.file.allow=always", "submodule", "add", "-q", url, "other");
			gitSync(root, "commit", "-qm", "subs");
			gitSync(path.join(root, "libs", "lib"), "checkout", "-q", older);
			await fs.writeFile(path.join(root, "other", "README.md"), "edited\n");

			const { files } = await getGitChanges(root);
			expect(files).toEqual([
				expect.objectContaining({
					path: "libs/lib",
					submodule: { from: newer, to: older, modified: false, untracked: false, initialized: true },
				}),
				expect.objectContaining({
					path: "other",
					submodule: { from: newer, to: newer, modified: true, untracked: false, initialized: true },
				}),
			]);
			// A page on Windows may spell the path with `\`.
			const moved = await getGitSubmodule(root, "libs\\lib");
			expect(moved).toMatchObject({
				path: "libs/lib",
				from: newer,
				to: older,
				files: [],
				pointerUnavailable: false,
			});
			expect(moved.pointer).toEqual([expect.objectContaining({ path: "b.txt", status: "D" })]);
			const dirty = await getGitSubmodule(root, "other");
			expect(dirty.pointer).toEqual([]);
			expect(dirty.files).toEqual([expect.objectContaining({ path: "README.md" })]);
			const range = await getGitSubmoduleDiff(root, { submodule: "libs/lib", path: "b.txt", pointer: true });
			expect(range.diff).toContain("-b");
			const edited = await getGitSubmoduleDiff(root, { submodule: "other", path: "README.md", pointer: false });
			expect(edited.diff).toContain("+edited");
			const pointer = await getGitDiff(root, "libs/lib");
			expect(pointer.diff).toContain(`+Subproject commit ${older}`);
			await expect(getGitSubmodule(root, "../escape")).rejects.toThrow(/Invalid submodule path/);
		} finally {
			await fs.rm(lib, { recursive: true, force: true });
		}
	});
});

/** Top-level `git` processes `run` starts (git's own trace2 log; a child git of a git is not counted). */
async function gitProcesses(run: () => Promise<unknown>): Promise<number> {
	const log = path.join(root, "..", `trace-${path.basename(root)}-${Math.random().toString(36).slice(2)}.json`);
	process.env.GIT_TRACE2_EVENT = log;
	try {
		await run();
	} finally {
		delete process.env.GIT_TRACE2_EVENT;
	}
	const text = await fs.readFile(log, "utf8").catch(() => "");
	await fs.rm(log, { force: true });
	return text.split("\n").filter(line => line.includes('"event":"version"') && !/"sid":"[^"]*\//.test(line)).length;
}

describe("git call environment", () => {
	it("never lets a git call take optional locks (a status refresh may not collide with the agent's own git)", async () => {
		const index = path.join(root, ".git", "index");
		const before = await fs.readFile(index);
		await fs.utimes(path.join(root, "README.md"), 946684800, 946684800);
		vi.stubEnv("GIT_OPTIONAL_LOCKS", "1");
		try {
			expect(await getGitStatus(root)).toMatchObject({ isRepo: true, unstaged: 0 });
			expect(await fs.readFile(index)).toEqual(before);
			// With optional locks enabled, the same status refresh writes the changed stat data.
			gitSync(root, "status", "--porcelain=v2");
			expect(await fs.readFile(index)).not.toEqual(before);
		} finally {
			vi.unstubAllEnvs();
		}
	});
});

describe("checkout fingerprint", () => {
	it("stays the same while nothing changes and moves with every change get_git_changes would show", async () => {
		const seen = new Set<string>();
		const next = async () => {
			const { fingerprint } = await getGitFingerprint(root);
			expect(seen.has(fingerprint)).toBe(false);
			seen.add(fingerprint);
			return fingerprint;
		};
		const clean = await next();
		expect((await getGitFingerprint(root)).fingerprint).toBe(clean);
		await fs.writeFile(path.join(root, "README.md"), "hello\none\n");
		await next();
		// Same status letters (" M"), different content: the line counts changed, so the fingerprint must too.
		await fs.writeFile(path.join(root, "README.md"), "hello\none\ntwo\nthree\n");
		await next();
		await fs.mkdir(path.join(root, "dir"));
		await fs.writeFile(path.join(root, "dir", "a.txt"), "a\n");
		await next();
		// A second untracked file inside the same untracked directory.
		await fs.writeFile(path.join(root, "dir", "b.txt"), "b\n");
		await next();
		gitSync(root, "add", ".");
		await next();
		gitSync(root, "commit", "-qm", "second");
		await next();
	});

	it("moves with a stash made, which leaves the status of the files unchanged", async () => {
		// The Changes bar shows the stash count: a stash made (or removed) changes it with no file changing, and the
		// panel kept the old count until something else moved.
		await fs.writeFile(path.join(root, "README.md"), "stashed\n");
		gitSync(root, "stash", "push", "-q");
		const one = (await getGitFingerprint(root)).fingerprint;
		await fs.writeFile(path.join(root, "README.md"), "stashed again\n");
		gitSync(root, "stash", "push", "-q");
		expect((await getGitFingerprint(root)).fingerprint).not.toBe(one);
	});

	it("answers for a folder outside a repository", async () => {
		const outside = await fs.mkdtemp(path.join(os.tmpdir(), "omp-no-repo-"));
		try {
			const first = await getGitFingerprint(outside);
			expect((await getGitFingerprint(outside)).fingerprint).toBe(first.fingerprint);
		} finally {
			await fs.rm(outside, { recursive: true, force: true });
		}
	});

	it("costs two git processes per poll where a full read costs nine", async () => {
		await fs.writeFile(path.join(root, "README.md"), "hello\nmore\n");
		const full = await gitProcesses(() => getGitChanges(root));
		const poll = await gitProcesses(() => getGitFingerprint(root));
		console.info(`git processes per Changes tick: full read ${full}, fingerprint poll ${poll}`);
		expect(full).toBeGreaterThanOrEqual(9);
		expect(poll).toBe(2);
	});

	it("costs one git process per poll once the root of the last full read is passed, with the same fingerprint", async () => {
		await fs.writeFile(path.join(root, "README.md"), "hello\nmore\n");
		const { root: known } = await getGitChanges(root);
		if (!known) throw new Error("expected a repository");
		const asked = await getGitFingerprint(root);
		let passed = asked;
		expect(await gitProcesses(async () => (passed = await getGitFingerprint(root, known)))).toBe(1);
		expect(passed.fingerprint).toBe(asked.fingerprint);
		await fs.writeFile(path.join(root, "README.md"), "hello\nmore\nagain\n");
		expect((await getGitFingerprint(root, known)).fingerprint).not.toBe(asked.fingerprint);
	});

	it("asks git for the root again when the passed one does not hold the folder", async () => {
		const elsewhere = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "omp-other-root-")));
		try {
			const asked = await getGitFingerprint(root);
			let passed = asked;
			expect(await gitProcesses(async () => (passed = await getGitFingerprint(root, elsewhere)))).toBe(2);
			expect(passed.fingerprint).toBe(asked.fingerprint);
			expect((await getGitFingerprint(root, "relative/root")).fingerprint).toBe(asked.fingerprint);
		} finally {
			await fs.rm(elsewhere, { recursive: true, force: true });
		}
	});
});

describe("a read in a repository-lock holder", () => {
	afterEach(() => {
		vi.useRealTimers();
	});

	it("never runs git once its holder was stopped, as a git the holder spawns never starts", async () => {
		vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
		const release = Promise.withResolvers<void>();
		const caught = Promise.withResolvers<unknown>();
		const stopped = withRepoLock(root, async () => {
			await release.promise;
			await getGitStatus(root).catch(caught.resolve);
		}).then(
			() => null,
			error => error,
		);
		await vi.advanceTimersByTimeAsync(REPO_LOCK_HOLD_MS);
		expect(await stopped).toBeInstanceOf(StepStalledError);
		const ran = await gitProcesses(async () => {
			release.resolve();
			expect(await caught.promise).toBeInstanceOf(StepStalledError);
		});
		expect(ran).toBe(0);
	});
});
