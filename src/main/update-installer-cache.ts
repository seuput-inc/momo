/**
 * The Windows setup cache, `%LOCALAPPDATA%\momo-updater` (electron-updater's `updaterCacheDirName`). It holds only an
 * update still to install (the owner's rule: no leftovers, no backups). Two copies of every setup used to stay, about
 * 600 MB together: the setup the updater downloaded to `pending\`, after it had installed, and `installer.exe`, the
 * copy of itself electron-builder's NSIS script leaves at every install for electron-updater's differential download,
 * which Momo never makes (it fetches whole setups and checks their SHA-512).
 *
 * The folder is per Windows account, not per Momo profile, so two Momo processes (two user-data profiles) share it.
 * Every pass and every download, from its marker write to its last byte, holds `momo-updater.lock` (created
 * exclusively; its holder touches it every quarter of `LOCK_STALE_MS`, and a lock whose process is gone, or untouched
 * for longer than that, is taken over). The cache and `pending\` are used only when each is a
 * real folder, never a link or junction leading elsewhere, and only the files the updater itself writes are removed.
 */

import { randomUUID } from "node:crypto";
import { promises as fs } from "node:fs";
import * as path from "node:path";
import { compareVersions } from "../shared/version";
import { UPDATE_ASSETS } from "./update-release";

/** The NSIS setup's copy of itself (`APP_INSTALLER_STORE_FILE`, app-builder-lib's `NsisTarget`). */
export const NSIS_SELF_COPY = "installer.exe";

/** The lock every Momo process holds while it prunes the cache or writes a download's marker. */
export const CACHE_LOCK = "momo-updater.lock";

/** A lock untouched this long is a process that hung or died with it: its holder touches it four times as often. */
export const LOCK_STALE_MS = 60_000;

/** How long a download waits for another process's pass before it gives up (the next check tries again). */
const LOCK_WAIT_MS = 10_000;

/**
 * What electron-updater left in `pending\` before Momo fetched its own setup: its record of the update and the setup it
 * downloaded under the release's NSIS name (`momo-${version}-setup.exe`, `electron-builder.win.yml`), finished or not.
 */
const LEGACY_PENDING = /^(?:update-info\.json|(?:temp-)?momo-\d+\.\d+\.\d+(?:-[0-9a-z.-]+)?-setup\.exe)$/;

export interface PrunedInstallerCache {
	readonly removed: string[];
	readonly bytes: number;
	readonly failed: { readonly file: string; readonly reason: string }[];
	/** Nothing was looked at: another Momo process holds the lock, or the cache or `pending\` is not a real folder. */
	readonly skipped?: "locked" | "unsafe";
}

export interface InstallerCacheOptions {
	/** Names compare without case, as on Windows (the default there). */
	readonly caseInsensitive?: boolean;
	/** How long a download waits for the lock. */
	readonly lockWait?: number;
}

/** Why a download could not prepare the cache. */
export class InstallerCacheError extends Error {
	readonly reason: "locked" | "unsafe";

	constructor(reason: InstallerCacheError["reason"], message: string) {
		super(message);
		this.name = "InstallerCacheError";
		this.reason = reason;
	}
}

type Role = "setup" | "marker" | "partial" | "leftover";

/** Names as the file system compares them. */
function namer(options: InstallerCacheOptions): (name: string) => string {
	const caseInsensitive = options.caseInsensitive ?? process.platform === "win32";
	return caseInsensitive ? name => name.toLowerCase() : name => name;
}

/** What a file in `pending\` is to the updater; undefined for a file it did not write, which stays. */
function pendingRole(name: string, key: (name: string) => string): Role | undefined {
	const setup = UPDATE_ASSETS.windows;
	const own = key(name);
	if (own === key(setup)) return "setup";
	if (own === key(`${setup}.version`)) return "marker";
	if (own === key(`${setup}.partial`)) return "partial";
	return LEGACY_PENDING.test(own) ? "leftover" : undefined;
}

function errorCode(error: unknown): string | undefined {
	return (error as NodeJS.ErrnoException | undefined)?.code;
}

function reasonOf(error: unknown): string {
	return error instanceof Error ? error.message : String(error);
}

/** `dir` is a real folder (true), something else such as a link or a junction (false), or not there (undefined). */
async function realFolder(dir: string): Promise<boolean | undefined> {
	const stat = await fs.lstat(dir).catch((error: unknown) => {
		if (errorCode(error) === "ENOENT") return undefined;
		throw error;
	});
	if (!stat) return undefined;
	return stat.isDirectory() && !stat.isSymbolicLink();
}

/** `pending` is a real folder that resolves to the cache's own `pending\`, not one a link inside it leads to. */
async function ownPending(root: string, pending: string, key: (name: string) => string): Promise<boolean | undefined> {
	const real = await realFolder(pending);
	if (real !== true) return real;
	const [resolvedRoot, resolvedPending] = await Promise.all([fs.realpath(root), fs.realpath(pending)]);
	return key(resolvedPending) === key(path.join(resolvedRoot, path.basename(pending)));
}

// ---------------------------------------------------------------------------------------------------------------
// The lock shared by every Momo process on this Windows account.

interface LockOwner {
	readonly pid?: unknown;
	readonly token?: unknown;
}

function alive(pid: number): boolean {
	try {
		process.kill(pid, 0);
		return true;
	} catch (error) {
		// EPERM: the process is there, it just is not ours to signal.
		return errorCode(error) === "EPERM";
	}
}

/** Removes the lock at `file` if its holder is gone or hung, and says so; a lock still held stays. */
async function clearStaleLock(file: string, now: number): Promise<boolean> {
	const stat = await fs.lstat(file).catch(() => undefined);
	if (!stat) return true;
	if (!stat.isFile()) return false;
	// Unreadable (being written, or held open by its writer): only its age tells.
	const text = await fs.readFile(file, "utf8").catch(() => undefined);
	let owner: LockOwner = {};
	try {
		owner = JSON.parse(text ?? "") as LockOwner;
	} catch {
		// Half written, or by something else: only its age tells.
	}
	const pid = typeof owner.pid === "number" && Number.isInteger(owner.pid) && owner.pid > 0 ? owner.pid : undefined;
	const old = now - stat.mtimeMs > LOCK_STALE_MS;
	if (!old && (pid === undefined || alive(pid))) return false;
	// Another process may have taken it over meanwhile: remove only the lock that was judged.
	if (text !== undefined && (await fs.readFile(file, "utf8").catch(() => undefined)) !== text) return false;
	return fs.rm(file, { force: true }).then(
		() => true,
		() => false,
	);
}

/** Takes the cache's lock, waiting up to `wait` ms; the returned function lets it go. Undefined: another process holds it. */
export async function takeCacheLock(root: string, wait = 0): Promise<(() => Promise<void>) | undefined> {
	const file = path.join(root, CACHE_LOCK);
	const token = randomUUID();
	const deadline = Date.now() + wait;
	for (;;) {
		try {
			await fs.writeFile(file, JSON.stringify({ pid: process.pid, token }), { flag: "wx" });
			const beat = setInterval(() => {
				const at = new Date();
				fs.utimes(file, at, at).catch(() => undefined);
			}, LOCK_STALE_MS / 4);
			beat.unref?.();
			return async () => {
				clearInterval(beat);
				const text = await fs.readFile(file, "utf8").catch(() => "");
				if (text.includes(token)) await fs.rm(file, { force: true }).catch(() => undefined);
			};
		} catch (error) {
			if (errorCode(error) !== "EEXIST") throw error;
		}
		if (await clearStaleLock(file, Date.now())) continue;
		if (Date.now() >= deadline) return undefined;
		await new Promise(resolve => setTimeout(resolve, 50));
	}
}

// ---------------------------------------------------------------------------------------------------------------
// The pass.

const NOTHING: PrunedInstallerCache = { removed: [], bytes: 0, failed: [] };

/** Removes `file` if it is a plain file; true once it is gone (or never was). */
async function removeFile(
	file: string,
	out: { removed: string[]; failed: { file: string; reason: string }[]; bytes: number },
): Promise<boolean> {
	const stat = await fs.lstat(file).catch(() => undefined);
	if (!stat) return true;
	if (!stat.isFile()) return false;
	try {
		await fs.rm(file);
		out.removed.push(file);
		out.bytes += stat.size;
		return true;
	} catch (error) {
		out.failed.push({ file, reason: reasonOf(error) });
		return false;
	}
}

async function names(dir: string): Promise<string[]> {
	return fs.readdir(dir).catch(() => [] as string[]);
}

/** The pass itself, with the lock held and both folders checked. */
async function prune(
	root: string,
	pending: string | undefined,
	version: string,
	key: (name: string) => string,
): Promise<PrunedInstallerCache> {
	const out = { removed: [] as string[], failed: [] as { file: string; reason: string }[], bytes: 0 };
	for (const name of await names(root)) {
		if (key(name) === key(NSIS_SELF_COPY)) await removeFile(path.join(root, name), out);
	}
	if (pending === undefined) return out;
	const byRole = new Map<Role, string[]>();
	for (const name of await names(pending)) {
		const role = pendingRole(name, key);
		if (role) byRole.set(role, [...(byRole.get(role) ?? []), path.join(pending, name)]);
	}
	for (const file of byRole.get("leftover") ?? []) await removeFile(file, out);
	const markers = byRole.get("marker") ?? [];
	// Two markers can only be names differing in case on a folder that tells them apart: whose is unknown, so all stay.
	if (markers.length !== 1) return out;
	const marker = markers[0] as string;
	const readMarker = () =>
		fs.readFile(marker, "utf8").then(
			text => text.trim(),
			() => undefined,
		);
	const written = await readMarker();
	const order = written ? compareVersions(written, version) : null;
	// A setup without a version nobody knows (one put there by hand, as the release's installed-update check does), and
	// a setup for a newer version is an update still to install: it stays with its marker and partial download.
	if (order === null || order > 0) return out;
	// Read again right before anything goes, so a marker another download wrote meanwhile keeps its files.
	if ((await readMarker()) !== written) return out;
	let gone = true;
	for (const file of [...(byRole.get("setup") ?? []), ...(byRole.get("partial") ?? [])]) {
		if (!(await removeFile(file, out))) gone = false;
	}
	// The marker goes last: a setup that could not go yet (still running, held by a scan) keeps it, so the next start
	// still knows it is an installed one and tries again.
	if (gone) await removeFile(marker, out);
	return out;
}

/**
 * Removes from `root` every setup the running `version` has no more use for: the NSIS self-copy, what electron-updater
 * left in `pending\`, and the downloaded setup with its partial and then its `.version` marker once that version is
 * not newer than `version`, because that install has happened or was superseded. A file the updater did not write stays,
 * and so does a folder. A file that cannot go stays for the next start; the others still go. Nothing is touched while
 * another Momo process holds the lock, or when the cache or `pending\` is a link or junction.
 */
export async function pruneInstallerCache(
	root: string,
	version: string,
	options: InstallerCacheOptions = {},
): Promise<PrunedInstallerCache> {
	const key = namer(options);
	const real = await realFolder(root);
	if (real === undefined) return NOTHING;
	if (!real) return { ...NOTHING, skipped: "unsafe" };
	const release = await takeCacheLock(root);
	if (!release) return { ...NOTHING, skipped: "locked" };
	try {
		const pending = path.join(root, "pending");
		const own = await ownPending(root, pending, key);
		if (own === false) return { ...NOTHING, skipped: "unsafe" };
		return await prune(root, own ? pending : undefined, version, key);
	} finally {
		await release();
	}
}

/**
 * Readies `pending\` for the download of `target` while the running app is `current`: the pass above, then the
 * `.version` marker naming `target`, with a partial download of another release dropped (the setup's name carries no
 * version, so that partial would fail its hash at the end). The lock stays held until the caller's `release`, after
 * the download: another Momo process's pass or download leaves the partial alone meanwhile. Throws
 * `InstallerCacheError` when the cache is a link or junction, or another Momo process holds the lock past `lockWait`.
 */
export async function prepareInstallerDownload(
	root: string,
	current: string,
	target: string,
	options: InstallerCacheOptions = {},
): Promise<{ readonly file: string; readonly pruned: PrunedInstallerCache; readonly release: () => Promise<void> }> {
	const key = namer(options);
	await fs.mkdir(root, { recursive: true });
	if (!(await realFolder(root))) throw new InstallerCacheError("unsafe", `${root} is not a real folder`);
	const release = await takeCacheLock(root, options.lockWait ?? LOCK_WAIT_MS);
	if (!release) throw new InstallerCacheError("locked", `another Momo is using ${root}`);
	let held = false;
	try {
		const pending = path.join(root, "pending");
		await fs.mkdir(pending).catch((error: unknown) => {
			if (errorCode(error) !== "EEXIST") throw error;
		});
		if (!(await ownPending(root, pending, key))) {
			throw new InstallerCacheError("unsafe", `${pending} is not a real folder`);
		}
		const pruned = await prune(root, pending, current, key);
		const file = path.join(pending, UPDATE_ASSETS.windows);
		const marker = `${file}.version`;
		// The download writes through these names: one that is a link would carry the writes elsewhere.
		for (const own of [file, marker, `${file}.partial`]) {
			const stat = await fs.lstat(own).catch(() => undefined);
			if (stat && !stat.isFile()) throw new InstallerCacheError("unsafe", `${own} is not a plain file`);
		}
		const kept = await fs.readFile(marker, "utf8").catch(() => "");
		if (kept !== target) {
			await fs.rm(`${file}.partial`, { force: true });
			await fs.writeFile(marker, target);
		}
		held = true;
		return { file, pruned, release };
	} finally {
		if (!held) await release();
	}
}
