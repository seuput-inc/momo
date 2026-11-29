import { lstatSync, realpathSync } from "node:fs";
import { basename, dirname, isAbsolute, resolve, sep } from "node:path";

function errorCode(error: unknown): string | undefined {
	return typeof error === "object" && error !== null && "code" in error && typeof error.code === "string"
		? error.code
		: undefined;
}

/**
 * Resolves `absPath` to its final realpath target. When the leaf (or trailing segments) do not exist yet,
 * resolves the deepest existing ancestor's realpath and re-attaches the missing suffix, rejecting any
 * dangling symlink along the path so no symlink component can escape `sessionsRoot`.
 */
function realPathOrAncestor(absPath: string): string | null {
	const tail: string[] = [];
	let current = absPath;
	for (;;) {
		try {
			const real = realpathSync(current);
			return tail.length > 0 ? resolve(real, ...tail.reverse()) : real;
		} catch (error) {
			if (errorCode(error) !== "ENOENT") return null;
		}
		try {
			// realpathSync threw ENOENT; if lstatSync still finds an entry here it is a dangling symlink.
			if (lstatSync(current).isSymbolicLink()) return null;
			return null;
		} catch (error) {
			if (errorCode(error) !== "ENOENT") return null;
		}
		const parent = dirname(current);
		if (parent === current) return null;
		tail.push(basename(current));
		current = parent;
	}
}

/**
 * True iff `sessionPath` is an absolute `.jsonl` file whose resolved realpath target is strictly inside
 * `sessionsRoot`'s realpath (rejecting symlink escapes, dangling symlinks, traversal, and sibling prefix
 * collisions such as `/sessions-evil`, while honoring Windows case-insensitivity and macOS `/var` aliases).
 */
export function isWithinSessionsRoot(sessionPath: string, sessionsRoot: string): boolean {
	if (!isAbsolute(sessionPath) || !isAbsolute(sessionsRoot)) return false;
	const resolvedTarget = resolve(sessionPath);
	const resolvedRoot = resolve(sessionsRoot);
	const win = process.platform === "win32";
	const endsJsonl = win ? resolvedTarget.toLowerCase().endsWith(".jsonl") : resolvedTarget.endsWith(".jsonl");
	if (!endsJsonl) return false;
	const realRoot = realPathOrAncestor(resolvedRoot);
	const realTarget = realPathOrAncestor(resolvedTarget);
	if (!realRoot || !realTarget) return false;
	const prefix = realRoot.endsWith(sep) ? realRoot : `${realRoot}${sep}`;
	if (realTarget.length <= prefix.length) return false;
	return win ? realTarget.toLowerCase().startsWith(prefix.toLowerCase()) : realTarget.startsWith(prefix);
}
