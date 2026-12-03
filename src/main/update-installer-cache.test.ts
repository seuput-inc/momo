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

	it("takes over a lock nobody touched for longer than the stale time", async () => {
		const root = cacheWith(installed());
		const lock = path.join(root, CACHE_LOCK);
		fs.writeFileSync(lock, JSON.stringify({ pid: process.pid, token: "hung" }));
		const long = new Date(Date.now() - LOCK_STALE_MS - 1_000);
		fs.utimesSync(lock, long, long);
		expect((await pruneInstallerCache(root, "0.7.1")).skipped).toBeUndefined();
		expect(left(root)).toEqual([]);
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
