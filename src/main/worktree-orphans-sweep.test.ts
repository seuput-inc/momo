import * as fs from "node:fs/promises";
import * as path from "node:path";
import { expect, it } from "vitest";
import { gitSync, initRepo } from "./local/git/test-repos";
import { orphanRepositories } from "./worktree-orphans";
import {
	addWorktree,
	deps,
	installOrphansRig,
	repo,
	root,
	SLOW,
	workspacesRoot,
	wtRoot,
} from "./worktree-orphans-test-rig";

installOrphansRig();

it(
	"finds the repositories of Momo's worktrees in both folders and keeps known projects in discovery order",
	async () => {
		const knownOnly = path.join(root, "known");
		const own = path.join(root, "own");
		await initRepo(knownOnly);
		await initRepo(own);
		const global = addWorktree("global");
		addWorktree("also-global");
		await fs.writeFile(path.join(wtRoot, "gui-file"), "");
		await fs.writeFile(path.join(wtRoot, "GUI-upper"), "");
		// Another repository's worktree where Momo puts one now, beside a stray file and a folder git cannot place.
		await fs.mkdir(path.join(workspacesRoot, "own"), { recursive: true });
		gitSync(own, "worktree", "add", "-q", "-b", "momo/topic", path.join(workspacesRoot, "own", "topic"), "main");
		await fs.writeFile(path.join(workspacesRoot, "stray-file"), "");
		await fs.mkdir(path.join(workspacesRoot, "plain", "not-a-worktree"), { recursive: true });
		const found = await orphanRepositories({
			openFolders: () => [],
			projects: () => [knownOnly, own, global, own, path.join(root, "missing")],
		});
		expect(found).toEqual({ root: workspacesRoot, repos: [repo, own], known: [repo, own, knownOnly] });
	},
	SLOW,
);

it(
	"keeps known projects when the global root is missing or is a file",
	async () => {
		const known = { ...deps, projects: () => [repo] };
		const expected = { root: workspacesRoot, repos: [], known: [repo] };
		await fs.rmdir(wtRoot);
		expect(await orphanRepositories(known)).toEqual(expected);
		await fs.writeFile(wtRoot, "not a folder");
		expect(await orphanRepositories(known)).toEqual(expected);
	},
	SLOW,
);
