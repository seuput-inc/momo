import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import {
	assertSafeSessionForDelete,
	isWithinSessionsRoot,
	resolveSessionPathWithinRoot,
} from "../../resources/gui-bridge/stock-helper/session-path";

const dirs: string[] = [];

afterEach(async () => {
	await Promise.all(dirs.splice(0).map(dir => fs.rm(dir, { recursive: true, force: true })));
});

describe("isWithinSessionsRoot security boundary", () => {
	it("rejects symlinked files, symlinked directories, dangling symlinks, sibling prefixes and traversal", async () => {
		const base = await fs.mkdtemp(path.join(os.tmpdir(), "momo-session-path-"));
		dirs.push(base);
		const sessionsRoot = path.join(base, "sessions");
		const projectDir = path.join(sessionsRoot, "-proj");
		const outsideDir = path.join(base, "outside");
		const siblingDir = path.join(base, "sessions-evil");
		await Promise.all([
			fs.mkdir(projectDir, { recursive: true }),
			fs.mkdir(outsideDir, { recursive: true }),
			fs.mkdir(siblingDir, { recursive: true }),
		]);

		const validFile = path.join(projectDir, "valid.jsonl");
		const outsideFile = path.join(outsideDir, "secret.jsonl");
		const siblingFile = path.join(siblingDir, "evil.jsonl");
		await Promise.all([
			fs.writeFile(validFile, "{}\n"),
			fs.writeFile(outsideFile, "{}\n"),
			fs.writeFile(siblingFile, "{}\n"),
		]);

		// Valid existing and not-yet-existing files strictly inside sessionsRoot pass.
		expect(isWithinSessionsRoot(validFile, sessionsRoot)).toBe(true);
		expect(isWithinSessionsRoot(path.join(projectDir, "missing.jsonl"), sessionsRoot)).toBe(true);
		expect(isWithinSessionsRoot(path.join(sessionsRoot, "not-jsonl.txt"), sessionsRoot)).toBe(false);

		// Sibling prefix collision and `..` traversal are rejected.
		expect(isWithinSessionsRoot(siblingFile, sessionsRoot)).toBe(false);
		expect(isWithinSessionsRoot(path.join(projectDir, "..", "..", "outside", "secret.jsonl"), sessionsRoot)).toBe(
			false,
		);

		// Symlinked file inside sessionsRoot pointing OUTSIDE or even INSIDE sessionsRoot is rejected via lstat.
		const fileEscape = path.join(projectDir, "escape.jsonl");
		await fs.symlink(outsideFile, fileEscape);
		expect(isWithinSessionsRoot(fileEscape, sessionsRoot)).toBe(false);
		const innerLink = path.join(projectDir, "inner-link.jsonl");
		await fs.symlink(validFile, innerLink);
		expect(isWithinSessionsRoot(innerLink, sessionsRoot)).toBe(false);
		expect(() => assertSafeSessionForDelete(innerLink, sessionsRoot)).toThrow("Invalid session path");

		// Symlinked directory inside sessionsRoot pointing outside is rejected for both existing and missing leaves.
		const dirEscape = path.join(sessionsRoot, "escape-dir");
		await fs.symlink(outsideDir, dirEscape, "dir");
		expect(isWithinSessionsRoot(path.join(dirEscape, "secret.jsonl"), sessionsRoot)).toBe(false);
		expect(isWithinSessionsRoot(path.join(dirEscape, "sub", "future.jsonl"), sessionsRoot)).toBe(false);

		// Dangling symlink inside sessionsRoot pointing outside is rejected.
		const dangling = path.join(projectDir, "dangling.jsonl");
		await fs.symlink(path.join(outsideDir, "never-created.jsonl"), dangling);
		expect(isWithinSessionsRoot(dangling, sessionsRoot)).toBe(false);

		// A symlink alias to sessionsRoot itself (like macOS /var -> /private/var) still allows valid descendants
		// and resolves to canonical realpaths strictly inside realRoot.
		const rootAlias = path.join(base, "sessions-alias");
		await fs.symlink(sessionsRoot, rootAlias, "dir");
		const resolved = resolveSessionPathWithinRoot(path.join(rootAlias, "-proj", "valid.jsonl"), sessionsRoot);
		expect(resolved).toEqual({
			sessionsRoot: await fs.realpath(sessionsRoot),
			sessionPath: await fs.realpath(validFile),
		});
		expect(isWithinSessionsRoot(path.join(rootAlias, "-proj", "missing.jsonl"), sessionsRoot)).toBe(true);

		// A real .jsonl file with a symlinked companion artifact directory pointing outside is rejected for delete.
		const withArtifactEscape = path.join(projectDir, "has-symlink-artifacts.jsonl");
		const artifactLink = path.join(projectDir, "has-symlink-artifacts");
		await fs.writeFile(withArtifactEscape, "{}\n");
		await fs.symlink(outsideDir, artifactLink, "dir");
		expect(() => assertSafeSessionForDelete(withArtifactEscape, sessionsRoot)).toThrow(
			"Invalid session artifact path",
		);

		// A real .jsonl file with a symlinked .bak sibling is also rejected for delete.
		const withBakEscape = path.join(projectDir, "has-symlink-bak.jsonl");
		const bakLink = path.join(projectDir, "has-symlink-bak.jsonl.123.bak");
		await fs.writeFile(withBakEscape, "{}\n");
		await fs.symlink(outsideFile, bakLink);
		expect(() => assertSafeSessionForDelete(withBakEscape, sessionsRoot)).toThrow("Invalid session artifact path");

		// A `.jsonl` file with an empty stem would compute the parent project dir itself — strictly rejected.
		const emptyStem = path.join(projectDir, ".jsonl");
		await fs.writeFile(emptyStem, "{}\n");
		expect(() => assertSafeSessionForDelete(emptyStem, sessionsRoot)).toThrow("Invalid session artifact path");

		// A `.jsonl` file directly under sessionsRoot (no parent project dir) is strictly rejected for delete.
		const rootLevel = path.join(sessionsRoot, "top.jsonl");
		await fs.writeFile(rootLevel, "{}\n");
		expect(() => assertSafeSessionForDelete(rootLevel, sessionsRoot)).toThrow("Invalid session path");

		// A companion path that is a regular file (not a directory!) is strictly rejected so rm -rf never deletes it.
		const withRegularFileCompanion = path.join(projectDir, "has-file-companion.jsonl");
		const regularCompanion = path.join(projectDir, "has-file-companion");
		await fs.writeFile(withRegularFileCompanion, "{}\n");
		await fs.writeFile(regularCompanion, "do-not-delete");
		expect(() => assertSafeSessionForDelete(withRegularFileCompanion, sessionsRoot)).toThrow(
			"Invalid session artifact path",
		);
		expect(await fs.readFile(regularCompanion, "utf8")).toBe("do-not-delete");

		// A legitimate real companion artifact directory strictly inside the project dir passes.
		const validWithDir = path.join(projectDir, "legit.jsonl");
		const validArtifactDir = path.join(projectDir, "legit");
		await fs.writeFile(validWithDir, "{}\n");
		await fs.mkdir(validArtifactDir);
		expect(() => assertSafeSessionForDelete(validWithDir, sessionsRoot)).not.toThrow();
	});
});
