import * as os from "node:os";
import type { UpdateLogDetails } from "./shell-host/shell-calls";
import { scrubUpdateText } from "./update-redaction";
/**
 * The Windows setup cache, `%LOCALAPPDATA%\momo-updater` (electron-updater's `updaterCacheDirName`). It holds only an
 * update still to install (the owner's rule: no leftovers, no backups). Two copies of every setup used to stay, about
 * 600 MB together: the setup the updater downloaded to `pending\`, after it had installed, and `installer.exe`, the
 * copy of itself electron-builder's NSIS script leaves at every install for electron-updater's differential download,
 * which Momo never makes (it fetches whole setups and checks their SHA-512).
 *
 * The folder is per Windows account, not per Momo profile, so two Momo processes (two user-data profiles) share it.
 * Every pass and every download, from its marker write to its last byte, holds `momo-updater.lock` (created
 * exclusively; its holder touches it every quarter of `LOCK_STALE_MS`). A lock is taken over only when its process is
 * gone, or when it names no process and was untouched for longer than that, one taker at a time (`clearStaleLock`); a
 * live holder keeps it however long it takes. The cache and `pending\` are used only when each is a real folder, never a
 * link or junction leading elsewhere, and only the files the updater itself writes are removed.
 */

import { randomUUID } from "node:crypto";
import { promises as fs, type Stats } from "node:fs";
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

/** A dead reclaim guard is renamed to such a name first, then removed; one a crash left is removed by a pass. */
const LOCK_TOMB = /^momo-updater\.lock\.[0-9a-f-]{36}\.stale$/;

/**
 * What electron-updater left in `pending\` before Momo fetched its own setup: its record of the update and the setup it
 * downloaded under the release's NSIS name (`momo-${version}-setup.exe`, `electron-builder.win.yml`), finished or not.
 */
const LEGACY_PENDING = /^(?:update-info\.json|(?:temp-)?momo-\d+\.\d+\.\d+(?:-[0-9a-z.-]+)?-setup\.exe)$/;

/** What follows `<setup>.version.` in the name of a marker being written. */
const MARKER_TEMP = /^[0-9a-f-]{36}\.tmp$/;

export interface PrunedInstallerCache {
	readonly removed: string[];
	readonly bytes: number;
	readonly failed: { readonly file: string; readonly reason: string; readonly code?: string }[];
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
	// A marker being written when its process ended (`prepareInstallerDownload`).
	if (own.startsWith(key(`${setup}.version.`)) && MARKER_TEMP.test(own.slice(setup.length + ".version.".length)))
		return "leftover";
	return LEGACY_PENDING.test(own) ? "leftover" : undefined;
}

function errorCode(error: unknown): string | undefined {
	return (error as NodeJS.ErrnoException | undefined)?.code;
}

/**
 * Why a file could not go that passes while the app runs: on Windows a setup that just ran, or a virus scan, backup or
 * indexer reading it, holds it open (`EBUSY`, `EPERM`, sometimes `EACCES`) for a while after the install.
 */
const TRANSIENT_CODES = new Set(["EBUSY", "EPERM", "EACCES"]);

const TRANSIENT_RETRY_DELAY_MS = 15;
const TRANSIENT_RETRIES = 4;

/** Retries a brief Windows sharing or `DELETE_PENDING` error (`EBUSY`/`EPERM`/`EACCES`) on lock file operations. */
async function retryTransient<T>(op: () => Promise<T>, retries = TRANSIENT_RETRIES): Promise<T> {
	for (let attempt = 0; ; attempt++) {
		try {
			return await op();
		} catch (error) {
			const code = errorCode(error);
			if (!code || !TRANSIENT_CODES.has(code) || attempt >= retries) throw error;
			await new Promise(resolve => setTimeout(resolve, TRANSIENT_RETRY_DELAY_MS));
		}
	}
}

/** A file of the pass could not go only because something held it for now: a later pass while the app runs may remove it. */
export function transientPruneFailure(pruned: PrunedInstallerCache): boolean {
	return pruned.failed.some(failure => failure.code !== undefined && TRANSIENT_CODES.has(failure.code));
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

function alive(pid: number): boolean {
	try {
		process.kill(pid, 0);
		return true;
	} catch (error) {
		// EPERM: the process is there, it just is not ours to signal.
		return errorCode(error) === "EPERM";
	}
}

/** The live-or-dead process a lock's text names; undefined when the text names none (unreadable, half written, not ours). */
function lockPid(text: string | undefined): number | undefined {
	let owner: unknown;
	try {
		owner = JSON.parse(text ?? "");
	} catch {
		return undefined;
	}
	if (typeof owner !== "object" || owner === null || Array.isArray(owner)) return undefined;
	const pid = (owner as { pid?: unknown }).pid;
	return typeof pid === "number" && Number.isInteger(pid) && pid > 0 ? pid : undefined;
}

/** A lock as it was looked at: null when it is not there, undefined when it is not a plain file or cannot be looked at. */
async function lookAt(file: string): Promise<{ readonly stat: Stats; readonly text?: string } | null | undefined> {
	let stat: Stats;
	try {
		stat = await retryTransient(() => fs.lstat(file));
	} catch (error) {
		return errorCode(error) === "ENOENT" ? null : undefined;
	}
	if (!stat.isFile()) return undefined;
	try {
		return { stat, text: await retryTransient(() => fs.readFile(file, "utf8")) };
	} catch (error) {
		if (errorCode(error) === "ENOENT") return null;
		return { stat, text: undefined };
	}
}

/** Its process is gone, or it names none and nobody touched it for `LOCK_STALE_MS`. A live holder's lock is never stale. */
function stale(lock: { readonly stat: Stats; readonly text?: string }, now: number): boolean {
	const pid = lockPid(lock.text);
	return pid === undefined ? now - lock.stat.mtimeMs > LOCK_STALE_MS : !alive(pid);
}

/**
 * Removes the reclaim guard at `guard` that a process ended holding. It is renamed to a name of this call's own first,
 * and put back when what was renamed is not the guard judged (another process took a new one meanwhile).
 * Returns true when a dead guard was removed so the caller can retry immediately.
 */
async function dropDeadGuard(guard: string, now: number): Promise<boolean> {
	const seen = await lookAt(guard);
	if (!seen || !stale(seen, now)) return false;
	const tomb = path.join(path.dirname(guard), `${CACHE_LOCK}.${randomUUID()}.stale`);
	try {
		await retryTransient(() => fs.rename(guard, tomb));
	} catch {
		return false;
	}
	const moved = await lookAt(tomb);
	const judged =
		moved?.stat.ino === seen.stat.ino &&
		moved.stat.mtimeMs === seen.stat.mtimeMs &&
		(seen.text === undefined || moved.text === seen.text);
	if (!judged) await fs.link(tomb, guard).catch(() => undefined);
	await retryTransient(() => fs.rm(tomb, { force: true })).catch(() => undefined);
	return judged;
}

/**
 * Removes the lock at `file` if it is stale (`stale`), and says so; a lock whose process is alive stays. Processes
 * taking over a lock go one at a time, each holding `<lock>.reclaim` (created exclusively) while it looks at the lock
 * again and removes it: the lock cannot change between that look and the removal, since only its holder, which is gone,
 * or the guard's holder removes it. So two takers of one stale lock never remove the lock a third has just taken.
 */
async function clearStaleLock(file: string, now: number): Promise<boolean> {
	const seen = await lookAt(file);
	if (seen === null) return true;
	if (!seen || !stale(seen, now)) return false;
	const guard = `${file}.reclaim`;
	const token = randomUUID();
	try {
		await retryTransient(() => fs.writeFile(guard, JSON.stringify({ pid: process.pid, token }), { flag: "wx" }));
	} catch (error) {
		if (errorCode(error) === "EEXIST") return await dropDeadGuard(guard, now);
		return false;
	}
	try {
		const again = await lookAt(file);
		if (again === null) return true;
		if (!again || !stale(again, Date.now())) return false;
		return await retryTransient(() => fs.unlink(file)).then(
			() => true,
			(error: unknown) => errorCode(error) === "ENOENT",
		);
	} finally {
		const text = await retryTransient(() => fs.readFile(guard, "utf8")).catch(() => "");
		if (text.includes(token)) await retryTransient(() => fs.rm(guard, { force: true })).catch(() => undefined);
	}
}

/** Takes the cache's lock, waiting up to `wait` ms; the returned function lets it go. Undefined: another process holds it. */
export async function takeCacheLock(root: string, wait = 0): Promise<(() => Promise<void>) | undefined> {
	const file = path.join(root, CACHE_LOCK);
	const token = randomUUID();
	const deadline = Date.now() + wait;
	for (;;) {
		try {
			await retryTransient(() => fs.writeFile(file, JSON.stringify({ pid: process.pid, token }), { flag: "wx" }));
			const beat = setInterval(() => {
				const at = new Date();
				fs.utimes(file, at, at).catch(() => undefined);
			}, LOCK_STALE_MS / 4);
			beat.unref?.();
			return async () => {
				clearInterval(beat);
				const text = await retryTransient(() => fs.readFile(file, "utf8")).catch(() => "");
				if (text.includes(token)) await retryTransient(() => fs.rm(file, { force: true })).catch(() => undefined);
			};
		} catch (error) {
			if (errorCode(error) !== "EEXIST") throw error;
		}
		if (await clearStaleLock(file, Date.now())) continue;
		const remaining = deadline - Date.now();
		if (remaining <= 0) return undefined;
		await new Promise(resolve => setTimeout(resolve, Math.min(25, remaining)));
	}
}

// ---------------------------------------------------------------------------------------------------------------
// The pass.

const NOTHING: PrunedInstallerCache = { removed: [], bytes: 0, failed: [] };

/** Removes `file` if it is a plain file; true once it is gone (or never was). A file that cannot be looked at stays. */
async function removeFile(
	file: string,
	out: { removed: string[]; failed: { file: string; reason: string; code?: string }[]; bytes: number },
): Promise<boolean> {
	let stat: Stats;
	try {
		stat = await fs.lstat(file);
	} catch (error) {
		if (errorCode(error) === "ENOENT") return true;
		out.failed.push({ file, reason: reasonOf(error), code: errorCode(error) });
		return false;
	}
	if (!stat.isFile()) return false;
	try {
		await fs.rm(file);
		out.removed.push(file);
		out.bytes += stat.size;
		return true;
	} catch (error) {
		out.failed.push({ file, reason: reasonOf(error), code: errorCode(error) });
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
	const out = { removed: [] as string[], failed: [] as { file: string; reason: string; code?: string }[], bytes: 0 };
	for (const name of await names(root)) {
		if (key(name) === key(NSIS_SELF_COPY) || LOCK_TOMB.test(name)) await removeFile(path.join(root, name), out);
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
	// Read only a plain file: a link would make another file's text decide what goes.
	const readMarker = async () => {
		const stat = await fs.lstat(marker).catch(() => undefined);
		if (!stat?.isFile() || stat.isSymbolicLink()) return undefined;
		return fs.readFile(marker, "utf8").then(
			text => text.trim(),
			() => undefined,
		);
	};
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
		const partial = `${file}.partial`;
		// The download writes through these names: one that is a link would carry the writes elsewhere.
		const stats = new Map<string, Stats | undefined>();
		for (const own of [file, marker, partial]) {
			const stat = await fs.lstat(own).catch((error: unknown) => {
				if (errorCode(error) === "ENOENT") return undefined;
				throw error;
			});
			if (stat && (!stat.isFile() || stat.isSymbolicLink())) {
				throw new InstallerCacheError("unsafe", `${own} is not a plain file`);
			}
			stats.set(own, stat);
		}
		const kept = stats.get(marker) ? await fs.readFile(marker, "utf8").catch(() => "") : "";
		// The download appends to the partial: a partial of another release, or one that is a second name of a file
		// (a hard link) elsewhere, goes first, so the download starts a new file of its own.
		const partialStat = stats.get(partial);
		if (partialStat && (kept !== target || partialStat.nlink !== 1)) await fs.unlink(partial);
		if (kept !== target) {
			// A new file renamed over the marker: never written through a second name of another file.
			const temp = `${marker}.${randomUUID()}.tmp`;
			try {
				await fs.writeFile(temp, target, { flag: "wx" });
				await fs.rename(temp, marker);
			} finally {
				await fs.rm(temp, { force: true }).catch(() => undefined);
			}
		}
		held = true;
		return { file, pruned, release };
	} finally {
		if (!held) await release();
	}
}

/**
 * When the start's pass is tried again after a setup could not go because something held it (`EBUSY`/`EPERM`/`EACCES`:
 * the setup that just ran, or a scan reading the 300 MB file). Before, that pass never ran again, and the setup stayed
 * on disk until the next start, which may be weeks away.
 */
export const PRUNE_RETRY_MS = [10_000, 60_000, 5 * 60_000, 15 * 60_000] as const;

/** electron-updater's cache folder, so a setup the last Electron build fetched is reused. */
export function windowsUpdaterCache(): string {
	const local = process.env.LOCALAPPDATA || path.join(os.homedir(), "AppData", "Local");
	return path.join(local, "momo-updater");
}

export function installerCachePasses(installedVersion: () => string, log: (details: UpdateLogDetails) => void) {
	/**
	 * The cache's passes in this process, one after another. A download writes its marker only after the pass before it
	 * settled, so the pass the first page started, if still running, never removes the marker or partial of a download
	 * begun meanwhile. Other Momo processes sharing the cache are kept out by its lock (`update-installer-cache.ts`).
	 */
	let cachePass: Promise<void> = Promise.resolve();

	function logPruned(pruned: PrunedInstallerCache, retry = 0): void {
		if (pruned.skipped) {
			log({ event: "cache-prune-skipped", reason: pruned.skipped });
			return;
		}
		const failure = pruned.failed[0];
		if (pruned.removed.length === 0 && !failure) return;
		log({
			event: "cache-pruned",
			files: pruned.removed.length,
			bytes: pruned.bytes,
			...(failure ? { kept: pruned.failed.length, reason: scrubUpdateText(failure.reason) } : {}),
			...(retry > 0 ? { retry } : {}),
		});
	}

	/** The waiting retry of the start's pass; cleared at quit. */
	let pruneRetry: ReturnType<typeof setTimeout> | undefined;
	/** Set at `will-quit`: a pass still running then schedules no retry. */
	let pruneStopped = false;

	function cancelPruneRetry(): void {
		if (pruneRetry !== undefined) clearTimeout(pruneRetry);
		pruneRetry = undefined;
	}

	function stopPruneRetries(): void {
		pruneStopped = true;
		cancelPruneRetry();
	}

	/** Tries the start's pass again after `PRUNE_RETRY_MS[retry]`, while the app runs; after the last one the next start tries. */
	function schedulePruneRetry(retry: number): void {
		const delay = PRUNE_RETRY_MS[retry];
		cancelPruneRetry();
		if (delay === undefined || pruneStopped) return;
		pruneRetry = setTimeout(() => {
			pruneRetry = undefined;
			void pruneWindowsInstallers(retry + 1);
		}, delay);
		pruneRetry.unref?.();
	}

	/**
	 * Takes the setups this version has no more use for out of the cache (`update-installer-cache.ts`), and logs it. A
	 * file something held for now is tried again a few times while the app runs (`PRUNE_RETRY_MS`). A retry goes through
	 * the same queue and lock as every pass, so it never touches a download under way, and a newer setup still stays.
	 */
	function pruneWindowsInstallers(retry = 0): Promise<void> {
		const pass = async () => {
			const pruned = await pruneInstallerCache(windowsUpdaterCache(), installedVersion()).catch((error: unknown) => {
				log({
					event: "cache-prune-failed",
					reason: scrubUpdateText(error instanceof Error ? error.message : String(error)),
				});
				return undefined;
			});
			if (!pruned) return;
			logPruned(pruned, retry);
			if (transientPruneFailure(pruned)) schedulePruneRetry(retry);
		};
		cachePass = cachePass.then(pass);
		return cachePass;
	}

	/**
	 * The Windows setup's file for the download of `version`, after the cache's pass (`prepareInstallerDownload`), with
	 * the cache's lock that the download holds until it ends: another Momo process neither prunes its partial nor writes
	 * another release's marker meanwhile.
	 */
	async function windowsInstallerDestination(
		version: string,
	): Promise<{ destination: string; release: () => Promise<void> }> {
		const prepared = cachePass.then(() =>
			prepareInstallerDownload(windowsUpdaterCache(), installedVersion(), version),
		);
		cachePass = prepared.then(
			() => undefined,
			() => undefined,
		);
		try {
			const { file, pruned, release } = await prepared;
			logPruned(pruned);
			return { destination: file, release };
		} catch (error) {
			if (!(error instanceof InstallerCacheError)) throw error;
			log({ event: "cache-unavailable", reason: error.reason });
			throw error;
		}
	}

	return { prune: pruneWindowsInstallers, stop: stopPruneRetries, prepare: windowsInstallerDestination };
}
