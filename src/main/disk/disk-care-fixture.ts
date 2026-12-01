/**
 * The world the disk-care tests share (never imported by app code): a project repository with a lockfile and a build
 * that writes `out/`, worktrees of it under a stand-in for stock's worktree root, and a `DiskCare` wired to fakes.
 * The tests are split over several files so they run side by side: each runs real git many times, slow on Windows.
 */
import { createHash } from "node:crypto";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, beforeEach } from "vitest";
import type { SavedWorktree } from "../../shared/disk-care";
import { gitSync, initRepo } from "../local/git/test-repos";
import { setOpenFoldersSource } from "../worktree-orphans";
import { realFolder } from "../worktree-removals";
import type { CacheTools } from "./caches";
import { DiskCare, type DiskCareDeps } from "./care";
import { SavedWorktreeStore } from "./saved-worktrees";

export const SLOW = 120_000;
export const DAY_MS = 24 * 60 * 60_000;
const HASH = "abcdef1";
const MONTH_MS = 30 * DAY_MS;

export interface DiskCareWorld {
	root: string;
	repo: string;
	userData: string;
	/** Where an earlier Momo kept the worktrees it saved (`<userData>/disk-care`); nothing adds to it now. */
	saved: SavedWorktreeStore;
	/** Folders open in a tab. */
	open: string[];
	/** Working folders of running processes; null when they cannot be told. */
	processes: string[] | null;
	logs: [string, Record<string, unknown>][];
	/** The tools the cache step asks; by default none is installed and no process runs. */
	tools: CacheTools;
	/** Disk care as of `now` (a month from now: every worktree idle). */
	care(now?: number, extra?: Partial<DiskCareDeps>): DiskCare;
	worktree(name: string): Promise<string>;
	/** An idle worktree with unlanded commits, uncommitted edits, an edited seeded `.env`, deps, build output and a hand-made dist. */
	busyWorktree(name: string): Promise<string>;
	/** The worktrees git lists for the repository, as real paths. */
	listed(): string[];
	savedRefs(): string[];
	/**
	 * What an earlier Momo's disk care left of `dir` (nothing saves a worktree now): what was staged and the rest of
	 * the uncommitted work as commits on a `momo/saved/…` branch, `archived` (files git does not keep) in the private
	 * archive with its manifest (and `overwrite`, tracked files whose edit it kept out of the commit, archived to be
	 * written over HEAD's copy), the record first in `saved.json`; then the folder removed, its own branch kept.
	 */
	savedByEarlierMomo(dir: string, archived: string[], overwrite?: string[]): Promise<SavedWorktree>;
}

const noTools = (): CacheTools => ({
	env: async () => ({ ...process.env, BUN_RUNTIME_TRANSPILER_CACHE_PATH: "0" }),
	find: async () => null,
	ps: null,
});

/** Registers the per-test setup and teardown; the returned world's fields are fresh in every test. */
export function diskCareWorld(): DiskCareWorld {
	let wtRoot = "";
	const env: Record<string, string | undefined> = {};
	const bridge = {
		request: async <T>(method: string): Promise<T> => {
			if (method !== "git.worktree_location") throw new Error(`unexpected bridge call ${method}`);
			return { root: wtRoot, hash: HASH } as T;
		},
	};
	const world: DiskCareWorld = {
		root: "",
		repo: "",
		userData: "",
		saved: new SavedWorktreeStore(""),
		open: [],
		processes: [],
		logs: [],
		tools: noTools(),
		care: (now = Date.now() + MONTH_MS, extra = {}) =>
			new DiskCare({
				bridge,
				openFolders: () => world.open,
				userData: world.userData,
				clearHttpCache: async () => {},
				httpCachePath: () => path.join(world.userData, "Cache"),
				cacheTools: world.tools,
				worktrees: true,
				log: (message, details) => world.logs.push([message, details]),
				broadcast: () => {},
				automatic: false,
				now: () => now,
				processFolders: async () => world.processes,
				...extra,
			}),
		worktree: async name => {
			const target = path.join(wtRoot, `gui-${name}-${HASH}`);
			gitSync(world.repo, "worktree", "add", "-q", "-b", `omp/agent/${name}`, target, "main");
			return fs.realpath(target);
		},
		busyWorktree: async name => {
			const dir = await world.worktree(name);
			await write(dir, "feature.ts", "export const done = 1;\n");
			gitSync(dir, "add", "feature.ts");
			gitSync(dir, "commit", "-q", "-m", "feature");
			await write(dir, "README.md", "hello, edited\n");
			await write(dir, "notes/todo.md", "next: tests\n");
			await write(dir, ".env", "API_KEY=edited-in-worktree\n");
			await write(dir, "node_modules/left-pad/package.json", '{"name":"left-pad"}\n');
			await write(dir, "node_modules/left-pad/index.js", "module.exports = 1;\n");
			// npm's receipt at the top of node_modules, written as its install ends.
			await write(dir, "node_modules/.package-lock.json", '{"lockfileVersion":3}\n');
			await write(dir, "out/main/index.js", "built\n");
			await write(dir, "dist/handmade.html", "<p>my page</p>\n");
			await write(dir, "config/.env.local", "STRIPE=sk-live-abcdefghijklmnopqrstuvwx\n");
			return dir;
		},
		listed: () =>
			gitSync(world.repo, "worktree", "list", "--porcelain")
				.split("\n")
				.filter(line => line.startsWith("worktree "))
				.map(line => realFolder(line.slice("worktree ".length))),
		savedRefs: () =>
			gitSync(world.repo, "for-each-ref", "--format=%(refname:short)", "refs/heads/momo/saved")
				.split("\n")
				.filter(Boolean),
		savedByEarlierMomo: async (dir, archived, overwrite = []) => {
			const id = `${path.basename(dir)}-earlier`;
			const head = gitSync(dir, "rev-parse", "HEAD");
			const branch = gitSync(dir, "branch", "--show-current") || null;
			const index = gitSync(dir, "write-tree");
			const staged =
				index === gitSync(dir, "rev-parse", "HEAD^{tree}")
					? undefined
					: gitSync(dir, "commit-tree", index, "-p", head, "-m", "staged");
			// Secrets never enter git: the archived files git does not already ignore are left out of the commit.
			const untracked = gitSync(dir, "ls-files", "--others", "--exclude-standard").split("\n");
			// A tracked file's edit kept out of it too (`overwrite`) is archived to be written over HEAD's copy on restore.
			const secrets = [...archived.filter(file => untracked.includes(file)), ...overwrite];
			gitSync(dir, "add", "-A", "--", ".", ...secrets.map(file => `:(exclude,literal)${file}`));
			const work = gitSync(dir, "commit-tree", gitSync(dir, "write-tree"), "-p", staged ?? head, "-m", "saved");
			const savedBranch = `momo/saved/${id}`;
			gitSync(dir, "branch", savedBranch, work);
			const archive = path.join(world.saved.dir, "saved", id);
			const files: { path: string; mode: number; size: number; overwrite?: boolean }[] = [];
			for (const file of [...archived, ...overwrite]) {
				const bytes = await fs.readFile(path.join(dir, file));
				await fs.mkdir(path.dirname(path.join(archive, "files", file)), { recursive: true });
				await fs.writeFile(path.join(archive, "files", file), bytes);
				files.push({
					path: file,
					mode: 0o600,
					size: bytes.length,
					...(overwrite.includes(file) ? { overwrite: true } : {}),
				});
			}
			await fs.writeFile(path.join(archive, "manifest.json"), JSON.stringify({ worktree: dir, files }));
			gitSync(world.repo, "worktree", "remove", "--force", dir);
			const record: SavedWorktree = {
				id,
				path: dir,
				repo: world.repo,
				branch,
				head,
				savedBranch,
				...(staged ? { staged } : {}),
				removedAt: Date.now(),
				archivedFiles: files.length,
				archivedBytes: files.reduce((sum, file) => sum + file.size, 0),
			};
			const list = path.join(world.saved.dir, "saved.json");
			const rows: unknown[] = JSON.parse(await fs.readFile(list, "utf8").catch(() => "[]"));
			await fs.writeFile(list, JSON.stringify([record, ...rows], null, 2));
			return record;
		},
	};

	beforeEach(async () => {
		const root = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "omp-disk-care-")));
		// Every run ends by measuring the home's `.omp`, the agent dir and bun's install cache. Windows reads the home from
		// USERPROFILE (not HOME), and CI names its real bun cache in BUN_INSTALL_CACHE_DIR: left alone, each case walked
		// the runner's whole cache file by file, about 20 s of a Windows case.
		const home = path.join(root, "home");
		for (const key of ["HOME", "USERPROFILE", "PI_CODING_AGENT_DIR", "BUN_INSTALL", "BUN_INSTALL_CACHE_DIR"])
			env[key] = process.env[key];
		process.env.HOME = home;
		process.env.USERPROFILE = home;
		process.env.PI_CODING_AGENT_DIR = path.join(home, ".omp", "agent");
		process.env.BUN_INSTALL = path.join(home, ".bun");
		delete process.env.BUN_INSTALL_CACHE_DIR;
		world.root = root;
		world.repo = path.join(root, "repo");
		wtRoot = path.join(root, "wt");
		world.userData = path.join(root, "userData");
		world.saved = new SavedWorktreeStore(path.join(world.userData, "disk-care"));
		world.open = [];
		world.processes = [];
		world.logs = [];
		world.tools = noTools();
		await initRepo(world.repo);
		// `initRepo` sets core.autocrlf=false: the seeded saved worktrees come back byte for byte. A project whose
		// dependencies come from a lockfile and whose build writes `out/`.
		await write(
			world.repo,
			"package.json",
			JSON.stringify({ scripts: { build: "electron-vite build" }, devDependencies: { "electron-vite": "1" } }),
		);
		await write(world.repo, "bun.lock", "{}\n");
		await write(world.repo, ".gitignore", ".env\nnode_modules/\nout/\ndist/\n");
		gitSync(world.repo, "add", ".");
		gitSync(world.repo, "commit", "-q", "-m", "project");
		await fs.mkdir(wtRoot, { recursive: true });
		setOpenFoldersSource(() => world.open);
	});

	afterEach(async () => {
		for (const [key, value] of Object.entries(env)) {
			if (value === undefined) delete process.env[key];
			else process.env[key] = value;
		}
		await fs.rm(world.root, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 });
	});

	return world;
}

export async function write(dir: string, file: string, content: string): Promise<void> {
	await fs.mkdir(path.dirname(path.join(dir, file)), { recursive: true });
	await fs.writeFile(path.join(dir, file), content);
}

export const exists = (file: string): Promise<boolean> =>
	fs.lstat(file).then(
		() => true,
		() => false,
	);

/** sha256 of every file in the worktree but git's own `.git` link. */
export async function fileHashes(dir: string): Promise<Record<string, string>> {
	const hashes: Record<string, string> = {};
	for (const entry of await fs.readdir(dir, { recursive: true, withFileTypes: true })) {
		if (!entry.isFile()) continue;
		const file = path.relative(dir, path.join(entry.parentPath, entry.name)).split(path.sep).join("/");
		if (file === ".git") continue;
		hashes[file] = createHash("sha256")
			.update(await fs.readFile(path.join(dir, file)))
			.digest("hex");
	}
	return hashes;
}
