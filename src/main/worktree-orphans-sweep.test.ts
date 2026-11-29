import * as fs from "node:fs/promises";
import * as path from "node:path";
import { describe, expect, it } from "vitest";
import { gitSync, initRepo } from "./local/git/test-repos";
import { orphanRepositories, sweepLandedWorktrees } from "./worktree-orphans";
import {
	addWorktree,
	deps,
	HASH,
	installOrphansRig,
	listedWorktrees,
	repo,
	root,
	SLOW,
	scene,
	wtRoot,
} from "./worktree-orphans-test-rig";
import { realFolder } from "./worktree-removals";

installOrphansRig();

it(
	"counts gui- entries in a project's own root and keeps known projects in discovery order",
	async () => {
		const knownOnly = path.join(root, "known");
		const own = path.join(root, "own");
		const ownRoot = path.join(root, "own-wt");
		const otherRoot = path.join(root, "other-wt");
		await initRepo(knownOnly);
		await initRepo(own);
		await fs.mkdir(ownRoot);
		await fs.writeFile(path.join(ownRoot, "gui-"), "");
		await fs.mkdir(path.join(otherRoot, "plain", "gui-nested"), { recursive: true });
		await fs.writeFile(path.join(otherRoot, "GUI-upper"), "");
		const global = addWorktree("global");
		addWorktree("also-global");
		await fs.writeFile(path.join(wtRoot, "gui-file"), "");
		const found = await orphanRepositories({
			bridge: {
				request: async <T>(_method: string, params?: { primaryRoot?: string }): Promise<T> => {
					const primary = params?.primaryRoot && realFolder(params.primaryRoot);
					const location = primary === own ? ownRoot : primary === knownOnly ? otherRoot : wtRoot;
					return { root: location, hash: HASH } as T;
				},
			},
			openFolders: () => [],
			projects: () => [knownOnly, own, global, own, path.join(root, "missing")],
		});
		expect(found).toEqual({ root: wtRoot, repos: [repo, own], known: [repo, knownOnly, own] });
	},
	SLOW,
);

it(
	"keeps known projects when the global root is missing or is a file",
	async () => {
		const known = { ...deps, projects: () => [repo] };
		const expected = { root: wtRoot, repos: [], known: [repo] };
		await fs.rmdir(wtRoot);
		expect(await orphanRepositories(known)).toEqual(expected);
		await fs.writeFile(wtRoot, "not a folder");
		expect(await orphanRepositories(known)).toEqual(expected);
	},
	SLOW,
);

describe("sweepLandedWorktrees", () => {
	const branches = () =>
		gitSync(repo, "branch", "--list", "omp/gui/*", "--format=%(refname:short)").split("\n").filter(Boolean).sort();

	it(
		"removes every landed, squash-merged, untouched and detached orphan and keeps its branch",
		async () => {
			const dirs = await scene();
			const before = branches();
			const report = await sweepLandedWorktrees(deps);
			expect(report.root).toBe(wtRoot);
			expect(report.failed).toEqual([]);
			expect(report.removed.map(worktree => worktree.path).sort()).toEqual(
				[dirs.landed, dirs.squashed, dirs.untouched, dirs.detached].sort(),
			);
			for (const key of ["landed", "squashed", "untouched", "detached"]) {
				await expect(fs.stat(dirs[key] as string)).rejects.toThrow();
				expect(listedWorktrees()).not.toContain(realFolder(dirs[key] as string));
			}
			// Every branch stays, merged or not.
			expect(branches()).toEqual(before);
		},
		SLOW,
	);

	it(
		"keeps a dirty, an unlanded, an in-use, an outside-the-root and a non-Momo worktree and the primary checkout",
		async () => {
			const dirs = await scene();
			const unlandedTip = gitSync(repo, "rev-parse", "omp/gui/unlanded");
			const report = await sweepLandedWorktrees(deps);
			expect(report.kept.map(worktree => worktree.state).sort()).toEqual(["dirty", "unlanded"]);
			for (const key of ["dirty", "unlanded", "inUse", "outside", "notGui"])
				expect(listedWorktrees(), key).toContain(realFolder(dirs[key] as string));
			expect(listedWorktrees()).toContain(realFolder(repo));
			expect(await fs.readFile(path.join(dirs.dirty, "scratch.txt"), "utf8")).toBe("unsaved");
			expect(gitSync(repo, "rev-parse", "omp/gui/unlanded")).toBe(unlandedTip);
		},
		SLOW,
	);

	it(
		"finds every repository with a worktree under the root and skips a folder git cannot place",
		async () => {
			const other = path.join(root, "other");
			await initRepo(other);
			const theirs = path.join(wtRoot, `gui-theirs-${HASH}`);
			gitSync(other, "worktree", "add", "-q", "-b", "omp/gui/theirs", theirs, "main");
			const ours = addWorktree("ours");
			await fs.mkdir(path.join(wtRoot, `gui-stray-${HASH}`));
			const report = await sweepLandedWorktrees(deps);
			expect(report.failed).toEqual([]);
			expect(report.removed.map(worktree => worktree.path).sort()).toEqual(
				[realFolder(theirs), realFolder(ours)].sort(),
			);
			await fs.stat(path.join(wtRoot, `gui-stray-${HASH}`));
		},
		SLOW,
	);

	it(
		"finds a repository whose own worktree.base puts its worktrees elsewhere through the projects this computer knows",
		async () => {
			const own = path.join(root, "own");
			const ownRoot = path.join(root, "own-wt");
			await initRepo(own);
			await fs.mkdir(ownRoot);
			const theirs = path.join(ownRoot, `gui-own-${HASH}`);
			gitSync(own, "worktree", "add", "-q", "-b", "omp/gui/own", theirs, "main");
			const plain = path.join(root, "plain");
			await fs.mkdir(plain);
			const located = {
				bridge: {
					request: async <T>(method: string, params?: { primaryRoot?: string }): Promise<T> => {
						if (method !== "git.worktree_location") throw new Error(`unexpected bridge call ${method}`);
						const mine = params?.primaryRoot !== undefined && realFolder(params.primaryRoot) === realFolder(own);
						return { root: mine ? ownRoot : wtRoot, hash: HASH } as T;
					},
				},
				openFolders: () => [],
			};
			expect((await sweepLandedWorktrees(located)).removed).toEqual([]);
			const report = await sweepLandedWorktrees({
				...located,
				projects: () => [own, plain, path.join(root, "gone"), repo],
			});
			expect(report.failed).toEqual([]);
			expect(report.removed.map(worktree => worktree.path)).toEqual([realFolder(theirs)]);
		},
		SLOW,
	);

	it(
		"removes nothing in a dry run and reports what would go",
		async () => {
			const dirs = await scene();
			const report = await sweepLandedWorktrees(deps, { dryRun: true });
			expect(report.removed.map(worktree => worktree.path).sort()).toEqual(
				[dirs.landed, dirs.squashed, dirs.untouched, dirs.detached].sort(),
			);
			for (const key of ["landed", "squashed", "untouched", "detached"]) await fs.stat(dirs[key] as string);
		},
		SLOW,
	);
});
