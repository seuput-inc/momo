/** A removal and a tab opening on the same worktree exclude each other; a removal waits for the omps that ran there. */
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { afterAll, afterEach, beforeEach, describe, expect, it } from "vitest";
import { stopCore } from "./core/process";
import { noteOmpExit, ompsExitedIn } from "./omp-exits";
import {
	foldersInside,
	realFolder,
	removalHolds,
	setWslIssuedFoldersSource,
	withRemovalClaim,
} from "./worktree-removals";

let root: string;
beforeEach(async () => {
	root = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "omp-removals-")));
	await fs.mkdir(path.join(root, "gui-a", "src"), { recursive: true });
	await fs.mkdir(path.join(root, "gui-b"), { recursive: true });
});
afterEach(() => fs.rm(root, { recursive: true, force: true }));
afterAll(async () => {
	await stopCore();
});

describe("withRemovalClaim", () => {
	it("keeps a guest worktree after host restart until the journal confirms exit", async () => {
		const worktree = path.join(root, "gui-a");
		const remove = () =>
			withRemovalClaim(
				worktree,
				() => [],
				async () => "removed",
			);
		try {
			setWslIssuedFoldersSource(async () => [path.join(worktree, "src")]);
			await expect(remove()).rejects.toMatchObject({ code: "in_use" });
			setWslIssuedFoldersSource(async () => []);
			await expect(remove()).resolves.toBe("removed");
		} finally {
			setWslIssuedFoldersSource(undefined);
		}
	});

	it("holds the worktree (and every folder in it) until the removal ends, refusing a second removal meanwhile", async () => {
		const worktree = path.join(root, "gui-a");
		let release: () => void = () => undefined;
		const running = withRemovalClaim(
			worktree,
			() => [],
			() => new Promise<void>(resolve => (release = resolve)),
		);
		expect(removalHolds(worktree)).toBe(true);
		expect(removalHolds(path.join(worktree, "src"))).toBe(true);
		expect(removalHolds(root)).toBe(false);
		await expect(
			withRemovalClaim(
				worktree,
				() => [],
				async () => "again",
			),
		).rejects.toMatchObject({ code: "in_use" });
		release();
		await running;
		expect(removalHolds(worktree)).toBe(false);
	});

	it("refuses when an open session's folder is the worktree or inside it, read at the claim", async () => {
		const worktree = path.join(root, "gui-a");
		let ran = false;
		await expect(
			withRemovalClaim(
				worktree,
				() => [path.join(worktree, "src")],
				async () => {
					ran = true;
				},
			),
		).rejects.toMatchObject({ code: "in_use" });
		expect(ran).toBe(false);
		expect(removalHolds(worktree)).toBe(false);
	});
});

describe("foldersInside", () => {
	it("is the worktree or strictly inside it, by real path", () => {
		const worktree = path.join(root, "gui-a");
		expect(foldersInside(worktree, [worktree])).toBe(true);
		expect(foldersInside(worktree, [path.join(worktree, "src")])).toBe(true);
		expect(foldersInside(worktree, [root])).toBe(false);
		expect(foldersInside(worktree, [`${worktree}x`])).toBe(false);
	});
});

describe("realFolder", () => {
	it("resolves a folder that does not exist", () => {
		expect(realFolder(path.join(root, "gone", ".", "a", "..", "b"))).toBe(path.join(root, "gone", "b"));
	});
});

describe("ompsExitedIn", () => {
	it("waits for an exit noted in the folder or inside it, and for nothing elsewhere", async () => {
		const worktree = path.join(root, "gui-a");
		const inside = Promise.withResolvers<void>();
		const { promise: never } = Promise.withResolvers<void>();
		noteOmpExit(path.join(worktree, "src"), inside.promise);
		noteOmpExit(path.join(root, "gui-b"), never);

		expect(await ompsExitedIn(worktree, 20)).toBe(false);
		const waiting = ompsExitedIn(worktree, 5_000);
		inside.resolve();
		expect(await waiting).toBe(true);
		expect(await ompsExitedIn(worktree, 20)).toBe(true);
		expect(await ompsExitedIn(path.join(root, "gui-b"), 20)).toBe(false);
	});

	it("keeps noted exits and held claims across a core replacement", async () => {
		const worktree = path.join(root, "gui-a");
		const going = Promise.withResolvers<void>();
		noteOmpExit(worktree, going.promise);
		let release: () => void = () => undefined;
		const removal = withRemovalClaim(
			worktree,
			() => [],
			() => new Promise<void>(resolve => (release = resolve)),
		);
		expect(removalHolds(worktree)).toBe(true);

		await stopCore();

		expect(removalHolds(path.join(worktree, "src"))).toBe(true);
		expect(await ompsExitedIn(worktree, 20)).toBe(false);
		going.resolve();
		expect(await ompsExitedIn(worktree, 5_000)).toBe(true);
		release();
		await removal;
		expect(removalHolds(worktree)).toBe(false);
	});
});
