import { lstatSync, readdirSync, realpathSync } from "node:fs";
import { basename, dirname, isAbsolute, join, resolve } from "node:path";

const realPathNative = typeof realpathSync.native === "function" ? realpathSync.native : realpathSync;

function errorCode(error: unknown): string | undefined {
	return typeof error === "object" && error !== null && "code" in error && typeof error.code === "string"
		? error.code
		: undefined;
}

/**
 * Normalizes ONLY a Windows drive letter (`c:\...` -> `C:\...`) to match `realpathSync.native` output,
 * NEVER unconditionally lowercasing directory or file names so case-sensitive directories on Windows
 * keep distinct entries intact.
 */
function normalizeDriveCase(p: string, windows = process.platform === "win32"): string {
	if (!windows) return p;
	return /^[a-z]:/.test(p) ? `${p[0]!.toUpperCase()}${p.slice(1)}` : p;
}

/**
 * Resolves `absPath` to its final OS-canonical realpath target via `realpathSync.native`. When the leaf
 * (or trailing segments) do not exist yet, resolves the deepest existing ancestor's realpath and re-attaches
 * the missing suffix, rejecting any dangling symlink along the path so no symlink component can escape.
 */
function realPathOrAncestor(absPath: string): string | null {
	const tail: string[] = [];
	let current = absPath;
	for (;;) {
		try {
			const real = normalizeDriveCase(realPathNative(current));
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
 * Best-effort canonical local path for matching live session owners across symlink/junction aliases
 * (e.g. macOS `/var` vs `/private/var`) without collapsing distinct case-sensitive directory entries.
 */
export function canonicalLocalPath(absPath: string): string {
	if (!isAbsolute(absPath)) return absPath;
	const resolved = normalizeDriveCase(resolve(absPath));
	return realPathOrAncestor(resolved) ?? resolved;
}

// A long Windows leaf may have a verbatim prefix even when its root does not.
// Compare the two realpaths in one spelling, keeping the originals for I/O.
function comparisonKey(real: string, windows: boolean): string {
	if (!windows) return real;
	const path = real.replaceAll("/", "\\");
	const plain = path.startsWith("\\\\?\\UNC\\")
		? `\\\\${path.slice(8)}`
		: /^\\\\\?\\[a-z]:\\/i.test(path)
			? path.slice(4)
			: path;
	return normalizeDriveCase(plain, true);
}

/** Strict containment of canonical realpaths, preserving case-sensitive directory names. */
export function isStrictlyInsideRoot(
	realTarget: string,
	realRoot: string,
	windows = process.platform === "win32",
): boolean {
	const target = comparisonKey(realTarget, windows);
	const root = comparisonKey(realRoot, windows);
	const sep = windows ? "\\" : "/";
	const prefix = root.endsWith(sep) ? root : root + sep;
	return target.length > prefix.length && target.startsWith(prefix);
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
 * (such as `/sessions-evil`), while honoring OS-canonical realpaths without collapsing case-sensitive dirs.
 */
export function resolveSessionPathWithinRoot(
	sessionPath: string,
	sessionsRoot: string,
): { sessionsRoot: string; sessionPath: string } | null {
	if (!isAbsolute(sessionPath) || !isAbsolute(sessionsRoot)) return null;
	const resolvedTarget = resolve(sessionPath);
	const resolvedRoot = resolve(sessionsRoot);
	const endsJsonl =
		process.platform === "win32" ? /\.jsonl$/i.test(resolvedTarget) : resolvedTarget.endsWith(".jsonl");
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
 * Verifies with `lstat` and `realpathSync.native` that a canonical session file and every companion path
 * stock `deleteSessionWithArtifacts` removes (the `<stem>` companion artifacts directory and `<name>.*.bak`
 * siblings) are strictly safe to remove:
 * - the session file lives inside a project directory under `canonicalSessionsRoot` and is a regular file;
 * - the companion artifacts directory is a real non-symlink directory strictly inside the session's parent
 *   project directory (never equal to `sessionsRoot`, never equal to the project dir, never a regular file),
 *   matching the session file's exact companion basename;
 * - sibling `.bak` backups are non-symlinks strictly inside the parent project directory.
 */
export function assertSafeSessionForDelete(canonicalSessionPath: string, canonicalSessionsRoot: string): void {
	const verified = resolveSessionPathWithinRoot(canonicalSessionPath, canonicalSessionsRoot);
	if (!verified) throw new Error("Invalid session path");
	const { sessionsRoot: realRoot, sessionPath: realTarget } = verified;
	const parentDir = dirname(realTarget);
	if (!isStrictlyInsideRoot(parentDir, realRoot)) throw new Error("Invalid session path");
	try {
		const stat = lstatSync(realTarget);
		if (stat.isSymbolicLink() || !stat.isFile()) throw new Error("Invalid session path");
		const finalTarget = normalizeDriveCase(realPathNative(realTarget));
		if (!isStrictlyInsideRoot(finalTarget, parentDir) || !isStrictlyInsideRoot(finalTarget, realRoot))
			throw new Error("Invalid session path");
	} catch (error) {
		if (errorCode(error) !== "ENOENT") throw error;
	}

	const fileBase = basename(realTarget);
	const expectedArtifactName = fileBase.slice(0, -".jsonl".length);
	if (
		!expectedArtifactName ||
		expectedArtifactName === "." ||
		expectedArtifactName === ".." ||
		expectedArtifactName.includes("/") ||
		expectedArtifactName.includes("\\")
	) {
		throw new Error("Invalid session artifact path");
	}
	const artifactsDir = join(parentDir, expectedArtifactName);
	if (
		artifactsDir === realRoot ||
		artifactsDir === parentDir ||
		dirname(artifactsDir) !== parentDir ||
		basename(artifactsDir) !== expectedArtifactName ||
		!isStrictlyInsideRoot(artifactsDir, parentDir) ||
		!isStrictlyInsideRoot(artifactsDir, realRoot)
	) {
		throw new Error("Invalid session artifact path");
	}
	try {
		const stat = lstatSync(artifactsDir);
		if (stat.isSymbolicLink() || !stat.isDirectory()) throw new Error("Invalid session artifact path");
		const realArtifactsDir = normalizeDriveCase(realPathNative(artifactsDir));
		if (
			realArtifactsDir === realRoot ||
			realArtifactsDir === parentDir ||
			dirname(realArtifactsDir) !== parentDir ||
			basename(realArtifactsDir) !== expectedArtifactName ||
			!isStrictlyInsideRoot(realArtifactsDir, parentDir) ||
			!isStrictlyInsideRoot(realArtifactsDir, realRoot)
		) {
			throw new Error("Invalid session artifact path");
		}
	} catch (error) {
		if (errorCode(error) !== "ENOENT") throw error;
	}

	const backupPrefix = `${fileBase}.`;
	try {
		for (const name of readdirSync(parentDir)) {
			if (!name.startsWith(backupPrefix) || !name.endsWith(".bak")) continue;
			const backupPath = join(parentDir, name);
			const stat = lstatSync(backupPath);
			if (stat.isSymbolicLink() || !stat.isFile()) throw new Error("Invalid session artifact path");
			const realBackup = normalizeDriveCase(realPathNative(backupPath));
			if (!isStrictlyInsideRoot(realBackup, parentDir) || !isStrictlyInsideRoot(realBackup, realRoot))
				throw new Error("Invalid session artifact path");
		}
	} catch (error) {
		if (errorCode(error) !== "ENOENT") throw error;
	}
}
