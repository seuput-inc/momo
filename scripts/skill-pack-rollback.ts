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

/** Whether `abs` exists, a link counted as itself (a broken one included); `existsSync` follows links. */
function present(abs: string): boolean {
	try {
		fs.lstatSync(abs);
		return true;
	} catch (error) {
		if ((error as NodeJS.ErrnoException).code === "ENOENT") return false;
		throw error;
	}
}

/**
 * `rel` under the repository's real folder, refused unless every part of it that exists is a real folder or file (no
 * link anywhere on the way, the target included), so a copy, delete or restore never lands outside the repository.
 */
function insideRoot(absRoot: string, realRoot: string, rel: string): string {
	const refuse = () => new Error(`skill pack rollback: ${rel} is not inside ${absRoot}`);
	const inside = path.relative(absRoot, path.resolve(absRoot, rel));
	if (!inside || inside.startsWith("..") || path.isAbsolute(inside)) throw refuse();
	let at = realRoot;
	for (const part of inside.split(path.sep)) {
		at = path.join(at, part);
		if (!present(at)) break;
		if (fs.lstatSync(at).isSymbolicLink()) throw refuse();
	}
	const abs = path.join(realRoot, inside);
	const back = path.relative(realRoot, abs);
	if (!back || back.startsWith("..") || path.isAbsolute(back)) throw refuse();
	return abs;
}

/** `paths` (relative to `root`) as they were, restored when `change` throws; the error is rethrown, marked. */
export function withRollback<T>(root: string, paths: readonly string[], change: () => T): T {
	const absRoot = path.resolve(root);
	const realRoot = fs.realpathSync(absRoot);
	const targets = paths.map(rel => insideRoot(absRoot, realRoot, rel));
	const backup = fs.mkdtempSync(path.join(os.tmpdir(), "skill-pack-rollback-"));
	try {
		const saved = targets.map((abs, index) => {
			if (!present(abs)) return null;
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
