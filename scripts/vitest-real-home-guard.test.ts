/**
 * The setup-file guard (vitest-real-home-guard.ts): a write anywhere under the developer's real home
 * throws, whatever HOME a test fakes, while this checkout and the temp dir stay writable.
 *
 * The probes sit in a directory that does not exist (`__momo_guard_probe__/…`, no `recursive`), so a
 * missing guard shows up as an ENOENT instead of a file landing in the real home.
 */
import * as fs from "node:fs";
import { appendFile, copyFile, mkdir, open, rename, rm, writeFile } from "node:fs/promises";
import { tmpdir, userInfo } from "node:os";
import { dirname, join, sep } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, describe, expect, it } from "vitest";
import type {} from "./vitest-real-home-guard";

// Only the setup file (vitest.setup.ts) installs the guard: importing the module here would hide a setup that lost it.
const ALLOW_REAL_HOME_ENV = "OMP_GUI_ALLOW_REAL_HOME";
const takeRealHomeViolations = (): string[] => globalThis.momoRealHomeWriteGuard?.violations.splice(0) ?? [];
const THIS_FILE = fileURLToPath(import.meta.url);
const realHome = userInfo().homedir;
const GUARD = /real-home guard/;
const probe = (...parts: string[]) => join(realHome, ...parts, "__momo_guard_probe__", "nested", "file");

const PROTECTED: Array<[string, string]> = [
	["~/.omp", probe(".omp")],
	["~/.momo", probe(".momo")],
	["~/.momo/bots", probe(".momo", "bots")],
	["~/momo/chats", probe("momo", "chats")],
	["~/momo/workspaces", probe("momo", "workspaces", "some-repo")],
	["~/.pi", probe(".pi")],
	["~/.config/omp", probe(".config", "omp")],
	["~/Library/Application Support/momo", probe("Library", "Application Support", "momo")],
	["%APPDATA%\\momo", probe("AppData", "Roaming", "momo")],
	["~/Documents", probe("Documents")],
	["~/.ssh", probe(".ssh")],
	["another worktree under ~/.omp/wt", probe(".omp", "wt", "some-other-worktree")],
];

const savedHome = { HOME: process.env.HOME, USERPROFILE: process.env.USERPROFILE };

afterEach(() => {
	for (const [key, value] of Object.entries(savedHome)) {
		if (value === undefined) delete process.env[key];
		else process.env[key] = value;
	}
	delete process.env[ALLOW_REAL_HOME_ENV];
	// This file refuses writes on purpose; the guard's own afterEach must not fail the test for them.
	takeRealHomeViolations();
});

describe("real-home write guard", () => {
	it("is installed by the setup file", () => {
		expect(globalThis.momoRealHomeWriteGuard).toBeDefined();
	});

	it.each(PROTECTED)("refuses promise writes under %s", async (_label, target) => {
		await expect(writeFile(target, "x")).rejects.toThrow(GUARD);
		await expect(appendFile(target, "x")).rejects.toThrow(GUARD);
		await expect(mkdir(target, { recursive: true })).rejects.toThrow(GUARD);
		await expect(rm(target, { force: true })).rejects.toThrow(GUARD);
		await expect(copyFile(THIS_FILE, target)).rejects.toThrow(GUARD);
		await expect(rename(THIS_FILE, target)).rejects.toThrow(GUARD);
		await expect(open(target, "w")).rejects.toThrow(GUARD);
		await expect(open(target, "a+")).rejects.toThrow(GUARD);
	});

	it.each(PROTECTED)("refuses sync, callback and stream writes under %s", (_label, target) => {
		expect(() => fs.writeFileSync(target, "x")).toThrow(GUARD);
		expect(() => fs.appendFileSync(target, "x")).toThrow(GUARD);
		expect(() => fs.mkdirSync(target, { recursive: true })).toThrow(GUARD);
		expect(() => fs.rmSync(target, { force: true })).toThrow(GUARD);
		expect(() => fs.openSync(target, fs.constants.O_WRONLY | fs.constants.O_CREAT)).toThrow(GUARD);
		expect(() => fs.writeFile(target, "x", () => {})).toThrow(GUARD);
		expect(() => fs.mkdir(target, () => {})).toThrow(GUARD);
		expect(() => fs.createWriteStream(target)).toThrow(GUARD);
	});

	it("still lets a read open the real home (only writes are refused)", async () => {
		await expect(open(probe(".omp"), "r")).rejects.toThrow(/ENOENT/);
		expect(() => fs.openSync(probe(".omp"), "r")).toThrow(/ENOENT/);
	});

	it("takes the real home from the passwd entry, not from a faked HOME", async () => {
		const faked = fs.mkdtempSync(join(tmpdir(), "momo-fake-home-"));
		process.env.HOME = faked;
		process.env.USERPROFILE = faked;
		await expect(writeFile(probe(".omp"), "x")).rejects.toThrow(GUARD);
		try {
			await writeFile(join(faked, "ok"), "fine");
			expect(fs.readFileSync(join(faked, "ok"), "utf8")).toBe("fine");
		} finally {
			await rm(faked, { recursive: true, force: true });
		}
	});

	it("leaves the temp dir writable", async () => {
		const dir = fs.mkdtempSync(join(tmpdir(), "momo-guard-"));
		try {
			const file = join(dir, "nested", "file");
			await mkdir(join(dir, "nested"));
			await writeFile(file, "ok");
			await appendFile(file, "!");
			expect(fs.readFileSync(file, "utf8")).toBe("ok!");
		} finally {
			await rm(dir, { recursive: true, force: true });
		}
	});

	it("leaves the temp dir writable by its real path too (a Windows runner's TEMP is an 8.3 short name)", async () => {
		const dir = fs.realpathSync.native(fs.mkdtempSync(join(tmpdir(), "momo-guard-real-")));
		try {
			await mkdir(join(dir, "bin"));
			await writeFile(join(dir, "bin", "file"), "ok");
		} finally {
			await rm(dir, { recursive: true, force: true });
		}
	});

	it("leaves this checkout writable", async () => {
		const dir = fs.mkdtempSync(join(dirname(THIS_FILE), "..", "node_modules", ".momo-guard-"));
		try {
			await writeFile(join(dir, "f"), "ok");
			expect(fs.readFileSync(join(dir, "f"), "utf8")).toBe("ok");
		} finally {
			await rm(dir, { recursive: true, force: true });
		}
	});

	it("lets a checkout Momo made in ~/momo/workspaces write itself, never its siblings or the chats", async () => {
		const { assertOutsideRealHome } = await import("./vitest-real-home-guard");
		const home = join(tmpdir(), "momo-guard-home");
		// The guard's own spelling of a folder: case folded where the disk ignores case.
		const folded = process.platform === "darwin" || process.platform === "win32";
		const at = (...parts: string[]) => {
			const folder = `${join(home, ...parts)}${sep}`;
			return folded ? folder.toLowerCase() : folder;
		};
		const workspaces = at("momo", "workspaces");
		const state = {
			roots: [at()],
			exempt: [at("momo", "workspaces", "momo", "feat"), at("momo")],
			momo: [at(".momo"), at("momo", "chats"), workspaces],
			violations: [],
		};
		const write =
			(...parts: string[]) =>
			() =>
				assertOutsideRealHome(state, "writeFile", join(home, ...parts));
		expect(write("momo", "workspaces", "momo", "feat", "node_modules", "f")).not.toThrow();
		expect(write("momo", "notes.md")).not.toThrow();
		expect(write("momo", "workspaces", "other", "f")).toThrow(GUARD);
		expect(write("momo", "chats", "f")).toThrow(GUARD);
		expect(state.violations).toHaveLength(2);
	});

	it("records a refused write even when the caller swallows the error, for afterEach to fail on", async () => {
		takeRealHomeViolations();
		await writeFile(probe(".omp"), "x").catch(() => undefined);
		const taken = takeRealHomeViolations();
		expect(taken).toHaveLength(1);
		expect(taken[0]).toMatch(GUARD);
	});

	it("is off when the real-omp opt-out is set", async () => {
		process.env[ALLOW_REAL_HOME_ENV] = "1";
		await expect(writeFile(probe(".omp"), "x")).rejects.toThrow(/ENOENT/);
	});
});
