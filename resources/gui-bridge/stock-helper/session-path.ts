import { lstatSync, readdirSync, realpathSync } from "node:fs";
import { basename, dirname, isAbsolute, join, resolve, sep } from "node:path";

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

function isStrictlyInsideRoot(realTarget: string, realRoot: string): boolean {
	const win = process.platform === "win32";
	const prefix = realRoot.endsWith(sep) ? realRoot : `${realRoot}${sep}`;
	if (realTarget.length <= prefix.length) return false;
	return win ? realTarget.toLowerCase().startsWith(prefix.toLowerCase()) : realTarget.startsWith(prefix);
}

/** Resolve `sessionsRoot` to its canonical realpath (or ancestor + suffix when not yet created). */
export function resolveSessionsRoot(sessionsRoot: string): string | null {
	if (!isAbsolute(sessionsRoot)) return null;
	return realPathOrAncestor(resolve(sessionsRoot));
}

/**
 * Resolves `sessionPath` and `sessionsRoot` to verified canonical realpaths strictly contained within
 * `sessionsRoot`. Rejects relative paths, non-`.jsonl` files, symlink target files (even when pointing inside
 * `sessionsRoot`), dangling symlinks, escaping symlink ancestors, traversal, and sibling prefix collisions
 * (such as `/sessions-evil`), while honoring Windows case-insensitivity and macOS `/var` aliases.
 */
export function resolveSessionPathWithinRoot(
	sessionPath: string,
	sessionsRoot: string,
): { sessionsRoot: string; sessionPath: string } | null {
	if (!isAbsolute(sessionPath) || !isAbsolute(sessionsRoot)) return null;
	const resolvedTarget = resolve(sessionPath);
	const resolvedRoot = resolve(sessionsRoot);
	const win = process.platform === "win32";
	const endsJsonl = win ? resolvedTarget.toLowerCase().endsWith(".jsonl") : resolvedTarget.endsWith(".jsonl");
	if (!endsJsonl) return null;
	try {
		if (lstatSync(resolvedTarget).isSymbolicLink()) return null;
	} catch (error) {
		if (errorCode(error) !== "ENOENT") return null;
	}
	const realRoot = realPathOrAncestor(resolvedRoot);
	const realTarget = realPathOrAncestor(resolvedTarget);
	if (!realRoot || !realTarget) return null;
	if (!isStrictlyInsideRoot(realTarget, realRoot)) return null;
	try {
		if (lstatSync(realTarget).isSymbolicLink()) return null;
	} catch (error) {
		if (errorCode(error) !== "ENOENT") return null;
	}
	return { sessionsRoot: realRoot, sessionPath: realTarget };
}

/**
 * True iff `sessionPath` resolves to a non-symlink `.jsonl` path strictly inside `sessionsRoot`'s realpath.
 */
export function isWithinSessionsRoot(sessionPath: string, sessionsRoot: string): boolean {
	return resolveSessionPathWithinRoot(sessionPath, sessionsRoot) !== null;
}

/**
 * Verifies with `lstat` and `realpath` that a canonical session file and every companion artifact path
 * stock `deleteSessionWithArtifacts` removes (the `<stem>` artifacts directory and `<name>.*.bak` siblings)
 * are not symlinks and remain strictly contained within `canonicalSessionsRoot`.
 */
export function assertSafeSessionForDelete(canonicalSessionPath: string, canonicalSessionsRoot: string): void {
	const verified = resolveSessionPathWithinRoot(canonicalSessionPath, canonicalSessionsRoot);
	if (!verified) throw new Error("Invalid session path");
	const { sessionsRoot: realRoot, sessionPath: realTarget } = verified;
	try {
		const stat = lstatSync(realTarget);
		if (stat.isSymbolicLink() || !stat.isFile()) throw new Error("Invalid session path");
		if (!isStrictlyInsideRoot(realpathSync(realTarget), realRoot)) throw new Error("Invalid session path");
	} catch (error) {
		if (errorCode(error) !== "ENOENT") throw error;
	}

	const artifactsDir = realTarget.slice(0, -".jsonl".length);
	if (!isStrictlyInsideRoot(artifactsDir, realRoot)) throw new Error("Invalid session artifact path");
	try {
		const stat = lstatSync(artifactsDir);
		if (stat.isSymbolicLink()) throw new Error("Invalid session artifact path");
		if (!isStrictlyInsideRoot(realpathSync(artifactsDir), realRoot)) throw new Error("Invalid session artifact path");
	} catch (error) {
		if (errorCode(error) !== "ENOENT") throw error;
	}

	const parentDir = dirname(realTarget);
	const backupPrefix = `${basename(realTarget)}.`;
	try {
		for (const name of readdirSync(parentDir)) {
			if (!name.startsWith(backupPrefix) || !name.endsWith(".bak")) continue;
			const backupPath = join(parentDir, name);
			const stat = lstatSync(backupPath);
			if (stat.isSymbolicLink()) throw new Error("Invalid session artifact path");
			if (!isStrictlyInsideRoot(realpathSync(backupPath), realRoot))
				throw new Error("Invalid session artifact path");
		}
	} catch (error) {
		if (errorCode(error) !== "ENOENT") throw error;
	}
}
