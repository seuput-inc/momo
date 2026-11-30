import * as fs from "node:fs/promises";
import * as path from "node:path";
import { describe, expect, it } from "vitest";
import { gitSync } from "../local/git/test-repos";
import { diskCareWorld, exists, SLOW, write } from "./disk-care-fixture";
import { listSavedWorktrees, restoreSavedWorktree } from "./saved-worktrees";

const w = diskCareWorld();

/** Worktrees an earlier Momo saved: nothing saves one now, but each stays listed and restorable. */
describe("disk care › saved worktrees", () => {
	it("reads the original saved.json format, canonicalizes repository aliases, keeps disk order on ties, and never rewrites it", async () => {
		const file = path.join(w.saved.dir, "saved.json");
		const alias = path.join(w.root, "repo-alias");
		await fs.symlink(w.repo, alias, "junction");
		const closed = path.join(w.root, "closed");
		const row = {
			path: closed,
			repo: w.repo,
			branch: null,
			head: "abc",
			savedBranch: null,
			archivedFiles: 0,
			archivedBytes: 0,
		};
		await fs.mkdir(w.saved.dir, { recursive: true });
		for (const invalid of ["{", "{}"]) {
			await fs.writeFile(file, invalid);
			expect(await w.saved.list(alias)).toEqual([]);
			expect(await w.saved.find({ folder: closed })).toBeNull();
			expect(await fs.readFile(file, "utf8")).toBe(invalid);
		}
		const before = [
			{ ...row, id: "tie-b", repo: alias, removedAt: 2, futureField: "retained" },
			{ ...row, id: "other", repo: w.root, removedAt: 3 },
			{ ...row, id: "tie-a", removedAt: 2 },
			{ ...row, id: "older", removedAt: 1 },
		];
		await fs.writeFile(file, JSON.stringify(before));
		expect((await w.saved.list(w.repo)).map(r => r.id)).toEqual(["tie-b", "tie-a", "older"]);
		expect((await w.saved.find({ folder: closed }))?.id).toBe("tie-b");
		expect(await w.saved.find({ id: "absent" })).toBeNull();
		expect(JSON.parse(await fs.readFile(file, "utf8"))).toEqual(before);
	});

	it(
		"brings back what was staged and what was edited after it, each where it was",
		async () => {
			const dir = await w.busyWorktree("staged");
			await write(dir, "README.md", "staged A\n");
			gitSync(dir, "add", "README.md");
			await write(dir, "README.md", "working B\n");
			await write(dir, "added.ts", "staged only\n");
			gitSync(dir, "add", "added.ts");
			await fs.rm(path.join(dir, "added.ts"));
			const record = await w.savedByEarlierMomo(dir, [".env", "config/.env.local", "dist/handmade.html"]);
			expect(record.staged).toBeTruthy();
			expect(w.listed()).not.toContain(dir);
			await restoreSavedWorktree(record.id, w.saved);
			expect(gitSync(dir, "show", ":README.md")).toBe("staged A");
			expect(await fs.readFile(path.join(dir, "README.md"), "utf8")).toBe("working B\n");
			expect(gitSync(dir, "show", ":added.ts")).toBe("staged only");
			expect(await exists(path.join(dir, "added.ts"))).toBe(false);
			expect(await fs.readFile(path.join(dir, "notes/todo.md"), "utf8")).toBe("next: tests\n");
		},
		SLOW,
	);

	it.skipIf(process.platform === "win32")(
		"restores the archived .env over the default a post-checkout hook writes, setting the default aside",
		async () => {
			const dir = await w.busyWorktree("hooked");
			const hook = path.join(w.repo, ".git", "hooks", "post-checkout");
			await fs.writeFile(hook, '#!/bin/sh\n[ -f .env ] || printf "DEFAULT=1\\n" > .env\n');
			await fs.chmod(hook, 0o755);
			const record = await w.savedByEarlierMomo(dir, [".env", "config/.env.local", "dist/handmade.html"]);
			const restored = await restoreSavedWorktree(record.id, w.saved);
			expect(restored.archive.skipped).toBe(0);
			expect(await fs.readFile(path.join(dir, ".env"), "utf8")).toBe("API_KEY=edited-in-worktree\n");
			expect(await fs.readFile(path.join(dir, ".env.momo-before-restore"), "utf8")).toBe("DEFAULT=1\n");
			expect(await listSavedWorktrees(w.repo, w.saved)).toEqual([]);
		},
		SLOW,
	);
});
