import { spawn } from "node:child_process";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
	CACHE_LOCK,
	LOCK_STALE_MS,
	NSIS_SELF_COPY,
	prepareInstallerDownload,
	pruneInstallerCache,
	takeCacheLock,
} from "./update-installer-cache";

const SETUP = "pending/momo-windows-setup.exe";
const roots: string[] = [];

/** A `momo-updater` folder holding `files` (path → contents). */
function cacheWith(files: Record<string, string>): string {
	const root = fs.mkdtempSync(path.join(os.tmpdir(), "momo-updater-"));
	roots.push(root);
	for (const [name, text] of Object.entries(files)) {
		const file = path.join(root, name);
		fs.mkdirSync(path.dirname(file), { recursive: true });
		fs.writeFileSync(file, text);
	}
	return root;
}

/** A new empty folder. */
function folder(): string {
	const dir = fs.mkdtempSync(path.join(os.tmpdir(), "momo-updater-elsewhere-"));
	roots.push(dir);
	return dir;
}

/** What is left, as sorted `/` paths. */
function left(root: string): string[] {
	return (fs.readdirSync(root, { recursive: true }) as string[])
		.filter(name => fs.lstatSync(path.join(root, name)).isFile())
		.map(name => name.split(path.sep).join("/"))
		.sort();
}

afterEach(() => {
	vi.restoreAllMocks();
	for (const root of roots.splice(0)) fs.rmSync(root, { recursive: true, force: true });
});

describe("pruneInstallerCache", () => {
	it("removes the setup that installed this version, the NSIS copy and what an older updater left", async () => {
		const root = cacheWith({
			[NSIS_SELF_COPY]: "12345",
			[SETUP]: "123",
			[`${SETUP}.version`]: "0.7.1",
			"pending/update-info.json": "{}",
			"pending/momo-0.6.0-setup.exe": "1",
		});
		const pruned = await pruneInstallerCache(root, "0.7.1");
		expect(left(root)).toEqual([]);
		expect(pruned.removed).toHaveLength(5);
		expect(pruned.bytes).toBe(5 + 3 + 5 + 2 + 1);
		expect(pruned.failed).toEqual([]);
	});

	it("removes a setup an older version downloaded and a newer one superseded", async () => {
		const root = cacheWith({ [SETUP]: "x", [`${SETUP}.version`]: "0.7.0", [`${SETUP}.partial`]: "x" });
		await pruneInstallerCache(root, "0.7.1");
		expect(left(root)).toEqual([]);
	});

	it("keeps an update still to install, with its marker and its partial download", async () => {
		const root = cacheWith({
			[NSIS_SELF_COPY]: "x",
			[SETUP]: "x",
			[`${SETUP}.version`]: "0.8.0\n",
			[`${SETUP}.partial`]: "x",
		});
		await pruneInstallerCache(root, "0.7.1");
		expect(left(root)).toEqual([SETUP, `${SETUP}.partial`, `${SETUP}.version`]);
	});

	it("keeps a setup whose version nobody wrote down", async () => {
		const root = cacheWith({ [NSIS_SELF_COPY]: "x", [SETUP]: "x" });
		await pruneInstallerCache(root, "0.7.1");
		expect(left(root)).toEqual([SETUP]);
	});

	it("leaves folders alone and answers nothing for a cache that is not there", async () => {
		const root = cacheWith({ "pending/nested/file.bin": "x" });
		await pruneInstallerCache(root, "0.7.1");
		expect(left(root)).toEqual(["pending/nested/file.bin"]);
		expect(await pruneInstallerCache(path.join(root, "missing"), "0.7.1")).toEqual({
			removed: [],
			bytes: 0,
			failed: [],
		});
	});

	it("removes only the files the updater writes: other files and folders in the cache stay", async () => {
		const root = cacheWith({
			[NSIS_SELF_COPY]: "x",
			"notes.txt": "x",
			"sub/installer.exe": "x",
			[SETUP]: "x",
			[`${SETUP}.version`]: "0.7.0",
			"pending/notes.txt": "x",
			"pending/other-setup.exe": "x",
			"pending/nested/momo-windows-setup.exe": "x",
		});
		await pruneInstallerCache(root, "0.7.1");
		expect(left(root)).toEqual([
			"notes.txt",
			"pending/nested/momo-windows-setup.exe",
			"pending/notes.txt",
			"pending/other-setup.exe",
			"sub/installer.exe",
		]);
	});

	it("matches the updater's names in any case on Windows: a newer setup stays, an installed one goes", async () => {
		const newer = cacheWith({
			"Installer.EXE": "x",
			"pending/MOMO-Windows-Setup.EXE": "x",
			"pending/Momo-Windows-Setup.exe.VERSION": "0.8.0",
			"pending/momo-windows-setup.exe.Partial": "x",
		});
		await pruneInstallerCache(newer, "0.7.1", { caseInsensitive: true });
		expect(left(newer)).toEqual([
			"pending/MOMO-Windows-Setup.EXE",
			"pending/Momo-Windows-Setup.exe.VERSION",
			"pending/momo-windows-setup.exe.Partial",
		]);
		const installed = cacheWith({
			"pending/MOMO-Windows-Setup.EXE": "x",
			"pending/Momo-Windows-Setup.exe.VERSION": "0.7.1",
			"pending/Update-Info.JSON": "{}",
		});
		await pruneInstallerCache(installed, "0.7.1", { caseInsensitive: true });
		expect(left(installed)).toEqual([]);
	});

	it("keeps the marker while the setup is held, and removes both once it is free", async () => {
		const root = cacheWith({ [SETUP]: "x", [`${SETUP}.version`]: "0.7.0", [`${SETUP}.partial`]: "x" });
		const rm = fs.promises.rm.bind(fs.promises);
		const held = vi.spyOn(fs.promises, "rm").mockImplementation(async (file, options) => {
			if (String(file).endsWith("momo-windows-setup.exe")) throw new Error("EBUSY: resource busy or locked");
			return rm(file, options);
		});
		const first = await pruneInstallerCache(root, "0.7.1");
		expect(first.failed.map(failure => path.basename(failure.file))).toEqual(["momo-windows-setup.exe"]);
		expect(left(root)).toEqual([SETUP, `${SETUP}.version`]);
		held.mockRestore();
		await pruneInstallerCache(root, "0.7.1");
		expect(left(root)).toEqual([]);
	});

	it("touches nothing when the cache or pending\\ is a link or junction to another folder", async () => {
		const elsewhere = folder();
		fs.writeFileSync(path.join(elsewhere, NSIS_SELF_COPY), "x");
		fs.writeFileSync(path.join(elsewhere, "momo-windows-setup.exe"), "x");
		fs.writeFileSync(path.join(elsewhere, "momo-windows-setup.exe.version"), "0.7.0");
		fs.writeFileSync(path.join(elsewhere, "update-info.json"), "{}");
		const before = left(elsewhere);

		const linkedRoot = path.join(folder(), "momo-updater");
		fs.symlinkSync(elsewhere, linkedRoot, "junction");
		expect(await pruneInstallerCache(linkedRoot, "0.7.1")).toMatchObject({ removed: [], skipped: "unsafe" });
		await expect(prepareInstallerDownload(linkedRoot, "0.7.1", "0.8.0")).rejects.toMatchObject({ reason: "unsafe" });

		const root = cacheWith({ [NSIS_SELF_COPY]: "x" });
		fs.symlinkSync(elsewhere, path.join(root, "pending"), "junction");
		expect(await pruneInstallerCache(root, "0.7.1")).toMatchObject({ removed: [], skipped: "unsafe" });
		await expect(prepareInstallerDownload(root, "0.7.1", "0.8.0")).rejects.toMatchObject({ reason: "unsafe" });
		expect(fs.existsSync(path.join(root, NSIS_SELF_COPY))).toBe(true);
		expect(fs.existsSync(path.join(root, CACHE_LOCK))).toBe(false);
		expect(left(elsewhere)).toEqual(before);
		expect(fs.readFileSync(path.join(elsewhere, "momo-windows-setup.exe.version"), "utf8")).toBe("0.7.0");
	});

	it("keeps the marker and the setup when the setup cannot be looked at (only ENOENT means gone)", async () => {
		const root = cacheWith({ [SETUP]: "x", [`${SETUP}.version`]: "0.7.0", [`${SETUP}.partial`]: "x" });
		const lstat = fs.promises.lstat.bind(fs.promises);
		vi.spyOn(fs.promises, "lstat").mockImplementation((async (file: fs.PathLike, options?: fs.StatOptions) => {
			if (String(file).endsWith("momo-windows-setup.exe")) {
				throw Object.assign(new Error("EACCES: permission denied"), { code: "EACCES" });
			}
			return lstat(file, options);
		}) as typeof fs.promises.lstat);
		const pruned = await pruneInstallerCache(root, "0.7.1");
		expect(pruned.failed.map(failure => path.basename(failure.file))).toEqual(["momo-windows-setup.exe"]);
		expect(left(root)).toEqual([SETUP, `${SETUP}.version`]);
	});

	it("never reads a marker that is a link: what it points to decides nothing", async () => {
		const elsewhere = folder();
		const outside = path.join(elsewhere, "version");
		fs.writeFileSync(outside, "0.7.0");
		const root = cacheWith({ [SETUP]: "x" });
		try {
			fs.symlinkSync(outside, path.join(root, `${SETUP}.version`), "file");
		} catch (error) {
			// Windows without Developer Mode cannot make file links; a junction cannot point at a file.
			if ((error as NodeJS.ErrnoException).code === "EPERM") return;
			throw error;
		}
		await pruneInstallerCache(root, "0.7.1");
		expect(left(root)).toEqual([SETUP]);
		expect(fs.readFileSync(outside, "utf8")).toBe("0.7.0");
	});

	it("writes the marker and the partial as new files, never through a hard link to a file elsewhere", async () => {
		const elsewhere = folder();
		const outsideMarker = path.join(elsewhere, "marker");
		const outsidePartial = path.join(elsewhere, "partial");
		fs.writeFileSync(outsideMarker, "0.8.0");
		fs.writeFileSync(outsidePartial, "keep me");
		const root = cacheWith({ "pending/.keep": "" });
		fs.linkSync(outsidePartial, path.join(root, `${SETUP}.partial`));
		fs.linkSync(outsideMarker, path.join(root, `${SETUP}.version`));
		const prepared = await prepareInstallerDownload(root, "0.7.1", "0.8.0");
		// The marker already names the target, but the partial is a second name of another file: it goes.
		expect(fs.existsSync(`${prepared.file}.partial`)).toBe(false);
		await prepared.release();
		fs.writeFileSync(outsideMarker, "0.7.9");
		fs.rmSync(`${prepared.file}.version`);
		fs.linkSync(outsideMarker, `${prepared.file}.version`);
		const next = await prepareInstallerDownload(root, "0.7.1", "0.8.0");
		await next.release();
		expect(fs.readFileSync(`${next.file}.version`, "utf8")).toBe("0.8.0");
		expect(fs.statSync(`${next.file}.version`).nlink).toBe(1);
		expect(fs.readFileSync(outsideMarker, "utf8")).toBe("0.7.9");
		expect(fs.readFileSync(outsidePartial, "utf8")).toBe("keep me");
		expect(left(root)).toEqual(["pending/.keep", `${SETUP}.version`]);
	});

	it("keeps a plain partial of the release being downloaded, so the download continues it", async () => {
		const root = cacheWith({ [`${SETUP}.version`]: "0.8.0", [`${SETUP}.partial`]: "bytes so far" });
		const prepared = await prepareInstallerDownload(root, "0.7.1", "0.8.0");
		await prepared.release();
		expect(fs.readFileSync(`${prepared.file}.partial`, "utf8")).toBe("bytes so far");
	});

	it("writes no marker through a link where the download's files go", async () => {
		const root = cacheWith({ "pending/.keep": "" });
		const elsewhere = folder();
		fs.symlinkSync(elsewhere, path.join(root, "pending", "momo-windows-setup.exe.version"), "junction");
		await expect(prepareInstallerDownload(root, "0.7.1", "0.8.0")).rejects.toMatchObject({ reason: "unsafe" });
		expect(fs.readdirSync(elsewhere)).toEqual([]);
		expect(fs.existsSync(path.join(root, CACHE_LOCK))).toBe(false);
	});
});

describe("the cache's lock between Momo processes", () => {
	/** An old setup this version installed, which a pass removes. */
	const installed = () => ({ [NSIS_SELF_COPY]: "x", [SETUP]: "x", [`${SETUP}.version`]: "0.7.0" });

	it("another process's pass skips the cache while one holds the lock, and runs once it ended", async () => {
		const root = cacheWith(installed());
		const other = spawn(process.execPath, ["-e", "setTimeout(() => {}, 60000)"], { stdio: "ignore" });
		try {
			expect(other.pid).toBeGreaterThan(0);
			fs.writeFileSync(path.join(root, CACHE_LOCK), JSON.stringify({ pid: other.pid, token: "profile-b" }));
			expect(await pruneInstallerCache(root, "0.7.1")).toMatchObject({ removed: [], skipped: "locked" });
			await expect(prepareInstallerDownload(root, "0.7.1", "0.8.0", { lockWait: 200 })).rejects.toMatchObject({
				reason: "locked",
			});
			expect(left(root)).toEqual([CACHE_LOCK, NSIS_SELF_COPY, SETUP, `${SETUP}.version`].sort());
		} finally {
			const exited = new Promise(resolve => other.once("exit", resolve));
			other.kill();
			await exited;
		}
		// Its process is gone: the lock is stale and the pass takes it over.
		const pruned = await pruneInstallerCache(root, "0.7.1");
		expect(pruned.skipped).toBeUndefined();
		expect(left(root)).toEqual([]);
	});

	/**
	 * A positive integer PID that no running process holds and parallel workers cannot reuse: Windows assigns PIDs as
	 * multiples of 4 well below 10^9 and aggressively reuses recently exited PIDs within milliseconds under parallel
	 * test load, while POSIX `PID_MAX` stays far below 999_999_999.
	 */
	function unusedPid(): number {
		for (let candidate = 999_999_999; candidate > 999_999_900; candidate -= 2) {
			try {
				process.kill(candidate, 0);
			} catch (error) {
				if ((error as NodeJS.ErrnoException).code !== "EPERM") return candidate;
			}
		}
		throw new Error("Could not find an unused PID");
	}

	/** Writes the lock with `text`, last touched `age` ms ago. */
	function lockWith(root: string, text: string, age = 0): string {
		const lock = path.join(root, CACHE_LOCK);
		fs.writeFileSync(lock, text);
		const at = new Date(Date.now() - age);
		fs.utimesSync(lock, at, at);
		return lock;
	}

	it("never takes over a lock whose process is alive, however long nobody touched it", async () => {
		const root = cacheWith(installed());
		lockWith(root, JSON.stringify({ pid: process.pid, token: "busy" }), LOCK_STALE_MS + 1_000);
		expect(await pruneInstallerCache(root, "0.7.1")).toMatchObject({ removed: [], skipped: "locked" });
		expect(left(root)).toEqual([CACHE_LOCK, NSIS_SELF_COPY, SETUP, `${SETUP}.version`].sort());
	});

	it("takes over a lock naming no process (null, not an object, half written) only once nobody touched it", async () => {
		for (const text of ["null", "[1]", "42", '"x"', '{"pid":', ""]) {
			const root = cacheWith(installed());
			lockWith(root, text);
			expect(await pruneInstallerCache(root, "0.7.1"), text).toMatchObject({ removed: [], skipped: "locked" });
			lockWith(root, text, LOCK_STALE_MS + 1_000);
			expect((await pruneInstallerCache(root, "0.7.1")).skipped, text).toBeUndefined();
			expect(left(root), text).toEqual([]);
		}
	});

	it("several takers of a dead process's lock at once: exactly one holds it, and no renamed lock is left", async () => {
		const pid = unusedPid();
		for (let round = 0; round < 25; round++) {
			const root = cacheWith({});
			lockWith(root, JSON.stringify({ pid, token: "gone" }));
			const takers = await Promise.all([1, 2, 3, 4].map(() => takeCacheLock(root, 100)));
			expect(takers.filter(Boolean), `round ${round}`).toHaveLength(1);
			expect(fs.readdirSync(root)).toEqual([CACHE_LOCK]);
			await takers.find(Boolean)?.();
			expect(fs.readdirSync(root)).toEqual([]);
		}
	}, 15_000);

	it("recovers from transient Windows DELETE_PENDING/sharing errors (EPERM/EBUSY/EACCES) while taking over a dead lock", async () => {
		const pid = unusedPid();
		const root = cacheWith({});
		lockWith(root, JSON.stringify({ pid, token: "gone" }));

		const realReadFile = fs.promises.readFile.bind(fs.promises);
		const realUnlink = fs.promises.unlink.bind(fs.promises);
		const realWriteFile = fs.promises.writeFile.bind(fs.promises);
		const realRm = fs.promises.rm.bind(fs.promises);

		let readFaults = 1;
		let unlinkFaults = 1;
		let writeAfterUnlinkFaults = 1;
		let guardRmFaults = 1;
		let unlinked = false;

		vi.spyOn(fs.promises, "readFile").mockImplementation(((file: fs.PathLike, options?: unknown) => {
			if (String(file).endsWith(CACHE_LOCK) && readFaults > 0) {
				readFaults--;
				return Promise.reject(Object.assign(new Error("EACCES: sharing violation"), { code: "EACCES" }));
			}
			return realReadFile(file, options as Parameters<typeof realReadFile>[1]);
		}) as typeof fs.promises.readFile);

		vi.spyOn(fs.promises, "unlink").mockImplementation(async file => {
			if (String(file).endsWith(CACHE_LOCK) && unlinkFaults > 0) {
				unlinkFaults--;
				throw Object.assign(new Error("EBUSY: resource busy"), { code: "EBUSY" });
			}
			await realUnlink(file);
			if (String(file).endsWith(CACHE_LOCK)) unlinked = true;
		});

		vi.spyOn(fs.promises, "writeFile").mockImplementation(((file: fs.PathLike, data: unknown, options?: unknown) => {
			if (String(file).endsWith(CACHE_LOCK) && unlinked && writeAfterUnlinkFaults > 0) {
				writeAfterUnlinkFaults--;
				return Promise.reject(Object.assign(new Error("EPERM: delete pending"), { code: "EPERM" }));
			}
			return realWriteFile(
				file,
				data as Parameters<typeof realWriteFile>[1],
				options as Parameters<typeof realWriteFile>[2],
			);
		}) as typeof fs.promises.writeFile);

		vi.spyOn(fs.promises, "rm").mockImplementation(async (file, options) => {
			if (String(file).endsWith(`${CACHE_LOCK}.reclaim`) && guardRmFaults > 0) {
				guardRmFaults--;
				throw Object.assign(new Error("EPERM: guard busy"), { code: "EPERM" });
			}
			return realRm(file, options);
		});

		const release = await takeCacheLock(root, 0);
		expect(release).toBeDefined();
		expect(readFaults).toBe(0);
		expect(unlinkFaults).toBe(0);
		expect(writeAfterUnlinkFaults).toBe(0);
		expect(guardRmFaults).toBe(0);
		expect(fs.readdirSync(root)).toEqual([CACHE_LOCK]);
		await release?.();
		expect(fs.readdirSync(root)).toEqual([]);
	});

	it("a reclaim guard its process left behind does not keep a dead process's lock forever", async () => {
		const root = cacheWith(installed());
		const pid = unusedPid();
		lockWith(root, JSON.stringify({ pid, token: "gone" }));
		fs.writeFileSync(path.join(root, `${CACHE_LOCK}.reclaim`), JSON.stringify({ pid, token: "reclaimer" }));
		const release = await takeCacheLock(root, 1_000);
		expect(release).toBeDefined();
		expect(fs.readdirSync(root).filter(name => name.startsWith(CACHE_LOCK))).toEqual([CACHE_LOCK]);
		await release?.();
	});

	it("a pass removes a renamed lock a crash left, and a marker a crash left half made", async () => {
		const root = cacheWith({
			[`${CACHE_LOCK}.0f0e0d0c-0b0a-4908-8706-050403020100.stale`]: "{}",
			[`${SETUP}.version.0f0e0d0c-0b0a-4908-8706-050403020100.tmp`]: "0.8",
			"momo-updater.lock.other": "x",
		});
		await pruneInstallerCache(root, "0.7.1");
		expect(left(root)).toEqual(["momo-updater.lock.other"]);
	});

	it("two takers at once: exactly one holds the lock", async () => {
		const root = cacheWith({});
		const takers = await Promise.all([takeCacheLock(root), takeCacheLock(root), takeCacheLock(root)]);
		expect(takers.filter(Boolean)).toHaveLength(1);
		await takers.find(Boolean)?.();
		expect(fs.existsSync(path.join(root, CACHE_LOCK))).toBe(false);
	});

	it("a download holds the lock until it ends: another pass leaves its marker and partial alone", async () => {
		const root = cacheWith(installed());
		const prepared = await prepareInstallerDownload(root, "0.7.1", "0.8.0");
		expect(left(root)).toEqual([CACHE_LOCK, `${SETUP}.version`].sort());
		fs.writeFileSync(`${prepared.file}.partial`, "bytes so far");
		expect(await takeCacheLock(root)).toBeUndefined();
		// A profile already on the version being downloaded would remove it, were it not for the lock.
		expect(await pruneInstallerCache(root, "0.8.0")).toMatchObject({ removed: [], skipped: "locked" });
		expect(left(root)).toEqual([CACHE_LOCK, `${SETUP}.partial`, `${SETUP}.version`].sort());
		await prepared.release();
		expect(fs.existsSync(path.join(root, CACHE_LOCK))).toBe(false);
		expect(fs.readFileSync(`${prepared.file}.version`, "utf8")).toBe("0.8.0");
		expect((await pruneInstallerCache(root, "0.8.0")).removed).toHaveLength(2);
	});
});
