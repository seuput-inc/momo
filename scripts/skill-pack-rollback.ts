/**
 * A built-in skill pack's bump either lands whole or leaves the checkout exactly as it was (`skill-packs.ts bump`): the
 * files the bump may write (the pack folder, its license copy, the notices, a generated module) are copied aside
 * first and put back when any step fails (the sync, the notices, the pack's tests, `licenses:check`), so a failed bump
 * never leaves a half-synced pack behind for the next build to ship. Only paths inside the repository are touched:
 * the user's own skill folders (`~/.claude`, `~/.agents`, …) are never a pack's, and Momo never updates them.
 */
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";

/** `paths` (relative to `root`) as they were, restored when `change` throws; the error is rethrown, marked. */
export function withRollback<T>(root: string, paths: readonly string[], change: () => T): T {
	const absRoot = path.resolve(root);
	const targets = paths.map(rel => {
		const abs = path.resolve(absRoot, rel);
		const inside = path.relative(absRoot, abs);
		if (!inside || inside.startsWith("..") || path.isAbsolute(inside))
			throw new Error(`skill pack rollback: ${rel} is not inside ${absRoot}`);
		return abs;
	});
	const backup = fs.mkdtempSync(path.join(os.tmpdir(), "skill-pack-rollback-"));
	try {
		const saved = targets.map((abs, index) => {
			if (!fs.existsSync(abs)) return null;
			const copy = path.join(backup, String(index));
			fs.cpSync(abs, copy, { recursive: true, verbatimSymlinks: true, preserveTimestamps: true });
			return copy;
		});
		try {
			return change();
		} catch (error) {
			targets.forEach((abs, index) => {
				fs.rmSync(abs, { recursive: true, force: true });
				const copy = saved[index];
				if (copy) fs.cpSync(copy, abs, { recursive: true, verbatimSymlinks: true, preserveTimestamps: true });
			});
			const message = error instanceof Error ? error.message : String(error);
			throw new Error(`${message}\n(rolled back: ${paths.join(", ")})`, { cause: error });
		}
	} finally {
		fs.rmSync(backup, { recursive: true, force: true });
	}
}
