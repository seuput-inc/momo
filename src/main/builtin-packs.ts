/**
 * Resolves the active folder for each of Momo's canonical built-in default skill packs: uses a runtime-updated
 * copy in `<userData>/builtin-skill-packs/<id>/` when it is strictly newer than the bundled copy (or a newer
 * commit recorded over the exact same bundled commit), otherwise falls back to `<builtinDir>/<id>`.
 *
 * Mirrors `native/momo/crates/core/src/ext/builtin_packs.rs` `managed_supersedes_bundled` so an upgraded Momo
 * app bundle is never shadowed by an older managed copy.
 */
import * as fs from "node:fs";
import { join } from "node:path";
import { isNewer } from "../shared/version";

export const BUILTIN_PACKS_MANAGED_DIR = "builtin-skill-packs";
const META_FILE = ".momo-pack-meta.json";

interface PackManifestHeader {
	version: string;
	commit: string;
}

function isRealDir(dir: string): boolean {
	try {
		const stat = fs.lstatSync(dir);
		return !stat.isSymbolicLink() && stat.isDirectory();
	} catch {
		return false;
	}
}

function readManifestHeader(file: string): PackManifestHeader | null {
	try {
		const parsed: unknown = JSON.parse(fs.readFileSync(file, "utf8"));
		if (typeof parsed !== "object" || parsed === null) return null;
		const { version, commit } = parsed as { version?: unknown; commit?: unknown };
		if (typeof version !== "string" || !version || typeof commit !== "string" || !commit) return null;
		return { version, commit };
	} catch {
		return null;
	}
}

function readBundledCommitMeta(file: string): string | null {
	try {
		const parsed: unknown = JSON.parse(fs.readFileSync(file, "utf8"));
		if (typeof parsed !== "object" || parsed === null) return null;
		const { bundledCommit } = parsed as { bundledCommit?: unknown };
		return typeof bundledCommit === "string" && bundledCommit ? bundledCommit : null;
	} catch {
		return null;
	}
}

export function resolveBuiltinPackDir(builtinDir: string, userDataDir: string | undefined, packId: string): string {
	const bundledDir = join(builtinDir, packId);
	if (!userDataDir) return bundledDir;
	const managedRoot = join(userDataDir, BUILTIN_PACKS_MANAGED_DIR);
	if (!isRealDir(managedRoot)) return bundledDir;
	const managedDir = join(managedRoot, packId);
	if (!isRealDir(managedDir)) return bundledDir;

	const manifestName = `${packId}-manifest.json`;
	const bundled = readManifestHeader(join(bundledDir, manifestName));
	const managed = readManifestHeader(join(managedDir, manifestName));
	if (!bundled || !managed) return bundledDir;

	if (isNewer(managed.version, bundled.version)) return managedDir;
	if (isNewer(bundled.version, managed.version)) return bundledDir;
	if (
		managed.version === bundled.version &&
		managed.commit !== bundled.commit &&
		readBundledCommitMeta(join(managedDir, META_FILE)) === bundled.commit
	) {
		return managedDir;
	}
	return bundledDir;
}
