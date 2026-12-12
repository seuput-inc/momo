import { chmodSync, mkdirSync, mkdtempSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { THIS_COMPUTER_PATH_TAB } from "../shared/ipc-types";
import { hub } from "./core/hub";
import { CorePort } from "./core/ports";
import { core } from "./core/process";
import { existingLocalPath, isLauncherPath, openLocalPath, type PathTabs } from "./open-path";
import { playShell } from "./preview/test-shell-port";
import { DevicesRig } from "./remote/test-devices";
import { itWithFileSymlinks } from "./test-symlinks";
import { IPC_POLICY } from "./web/ipc-policy";
import type { CoreIpcPortCall } from "./web/ipc-registry";
import { mutateWorkspace } from "./workspace-fs";

let dir: string;
beforeEach(() => {
	dir = mkdtempSync(path.join(os.tmpdir(), "open-path-"));
});
afterEach(() => {
	rmSync(dir, { recursive: true, force: true });
});

function fakeShell(openError = "") {
	return {
		openPath: vi.fn(async (_file: string) => openError),
		showItemInFolder: vi.fn((_file: string) => {}),
	};
}

function file(name: string, body = "x", mode = 0o644): string {
	const target = path.join(dir, name);
	writeFileSync(target, body);
	chmodSync(target, mode);
	return target;
}

describe("isLauncherPath", () => {
	it.each([
		"run.command",
		"tool.TOOL",
		"x.terminal",
		"x.workflow",
		"x.pkg",
		"x.dmg",
		"x.scpt",
		"x.webloc",
		"x.inetloc",
		"x.fileloc",
		"run.sh",
		"x.jar",
		// python.org's install registers Python Launcher, which runs a script on open; an interpreter install can claim the others.
		"x.py",
		"x.pyw",
		"x.pyz",
		"x.pl",
		"x.rb",
	])("refuses %s on macOS", async name => {
		expect(await isLauncherPath(file(name), "darwin")).toBe(true);
	});

	it.each([
		"x.exe",
		"X.EXE",
		"x.bat",
		"x.cmd",
		"x.ps1",
		"x.lnk",
		"x.url",
		"x.msi",
		"x.vbs",
		"x.js",
		"x.hta",
		"x.scr",
		"x.jar",
		"x.exe.",
		"x.exe ",
		"x.chm",
		"x.settingcontent-ms",
		"x.website",
		"x.appinstaller",
		"x.xll",
		"x.wsc",
		"x.sct",
		"x.theme",
		"x.themepack",
	])("refuses %s on Windows", async name => {
		expect(await isLauncherPath(path.join(dir, name), "win32")).toBe(true);
	});

	it("refuses an .app bundle directory", async () => {
		const bundle = path.join(dir, "Thing.app");
		mkdirSync(bundle);
		expect(await isLauncherPath(bundle, "darwin")).toBe(true);
	});

	// NTFS has no exec bit (a chmod 0o755 file stats as 0o666), so these two need a POSIX filesystem.
	const posixFs = it.skipIf(process.platform === "win32");

	posixFs("refuses an extensionless regular file with an executable bit on POSIX", async () => {
		expect(await isLauncherPath(file("runme", "#!/bin/sh\n", 0o755), "darwin")).toBe(true);
	});

	it("does not treat the exec bit as meaningful on Windows", async () => {
		expect(await isLauncherPath(file("notes", "x", 0o755), "win32")).toBe(false);
	});

	itWithFileSymlinks("refuses a plain-looking symlink to a launcher", async () => {
		const real = file("real.command");
		const link = path.join(dir, "readme.txt");
		symlinkSync(real, link);
		expect(await isLauncherPath(link, "darwin")).toBe(true);
	});

	posixFs("refuses a symlink to an executable file", async () => {
		const real = file("real", "#!/bin/sh\n", 0o755);
		const link = path.join(dir, "notes.txt");
		symlinkSync(real, link);
		expect(await isLauncherPath(link, "darwin")).toBe(true);
	});

	it("keeps ordinary documents, source and directories openable", async () => {
		for (const name of ["a.txt", "a.md", "a.ts", "a.png", "a.pdf", "a.json", "a.html"]) {
			expect(await isLauncherPath(file(name), "darwin")).toBe(false);
		}
		const folder = path.join(dir, "docs");
		mkdirSync(folder);
		expect(await isLauncherPath(folder, "darwin")).toBe(false);
	});

	it("keeps .js openable on macOS, where it opens in an editor", async () => {
		expect(await isLauncherPath(file("a.js"), "darwin")).toBe(false);
	});
});

describe("openLocalPath", () => {
	it("opens an ordinary file", async () => {
		const shell = fakeShell();
		const target = file("a.txt");
		expect(await openLocalPath(target, shell, "darwin")).toBe("opened");
		expect(shell.openPath).toHaveBeenCalledWith(target);
		expect(shell.showItemInFolder).not.toHaveBeenCalled();
	});

	it("reveals a launcher without ever opening it", async () => {
		const shell = fakeShell();
		const target = file("run.command", "#!/bin/sh\n", 0o755);
		expect(await openLocalPath(target, shell, "darwin")).toBe("revealed");
		expect(shell.openPath).not.toHaveBeenCalled();
		expect(shell.showItemInFolder).toHaveBeenCalledWith(target);
	});

	it("falls back to revealing when the system has no app for the file", async () => {
		const shell = fakeShell("no application");
		const target = file("a.xyz");
		expect(await openLocalPath(target, shell, "darwin")).toBe("revealed");
		expect(shell.showItemInFolder).toHaveBeenCalledWith(target);
	});
});

describe("existingLocalPath", () => {
	/**
	 * A window whose active tab runs on a paired host; tab "t-local" runs here in `dir`. `nativeWindow` false: a paired
	 * page with desktop control (or an agent), whose active tab may as well be local (`localActive`).
	 */
	const hostTabActive = ({ nativeWindow = true, localActive = false } = {}): PathTabs => {
		const local = (tab?: string) => tab === "t-local" || (tab === undefined && localActive);
		return {
			deviceOf: tab => (local(tab) ? undefined : tab === undefined || tab === "t-host" ? "dev-studio" : undefined),
			workspaceOf: tab => (local(tab) ? dir : null),
			nativeWindow,
		};
	};

	it("refuses a path while a paired host's tab is active or named: it is the host's file", async () => {
		const target = file("notes.md");
		expect(await existingLocalPath(target, undefined, hostTabActive())).toMatchObject({
			ok: false,
			code: "remote_path_native",
		});
		expect(await existingLocalPath(target, "t-host", hostTabActive())).toMatchObject({
			ok: false,
			code: "remote_path_native",
		});
	});

	it("opens a path of this computer's own lists whichever tab is active", async () => {
		const target = file("notes.md");
		expect(await existingLocalPath(target, THIS_COMPUTER_PATH_TAB, hostTabActive())).toEqual({
			ok: true,
			path: target,
		});
		// A folder too (a project's), and still only one that is there.
		expect(await existingLocalPath(dir, THIS_COMPUTER_PATH_TAB, hostTabActive())).toEqual({ ok: true, path: dir });
		expect(await existingLocalPath(path.join(dir, "gone"), THIS_COMPUTER_PATH_TAB, hostTabActive())).toMatchObject({
			ok: false,
			code: "file_not_found",
		});
	});

	it("refuses a home-relative path for this computer's lists before expanding it", async () => {
		for (const target of ["~/", "~/.zshrc"])
			expect(await existingLocalPath(target, THIS_COMPUTER_PATH_TAB, hostTabActive())).toMatchObject({
				ok: false,
				code: "no_workspace",
			});
	});

	it("never lets a paired page's marker lift the ownership check: the active tab's rules hold", async () => {
		const target = file("notes.md");
		const page = hostTabActive({ nativeWindow: false });
		// Its active tab is the host's: the marker does not make an arbitrary path of this computer openable.
		expect(await existingLocalPath(target, THIS_COMPUTER_PATH_TAB, page)).toMatchObject({
			ok: false,
			code: "remote_path_native",
		});
		// Its active tab is this computer's: as without the marker (a relative path resolves in that tab's workspace).
		const localPage = hostTabActive({ nativeWindow: false, localActive: true });
		expect(await existingLocalPath(target, THIS_COMPUTER_PATH_TAB, localPage)).toEqual({ ok: true, path: target });
		expect(await existingLocalPath("notes.md", THIS_COMPUTER_PATH_TAB, localPage)).toEqual({
			ok: true,
			path: path.join(dir, "notes.md"),
		});
	});

	it("resolves no relative path for this computer's lists: no tab's workspace is theirs", async () => {
		file("notes.md");
		expect(await existingLocalPath("notes.md", THIS_COMPUTER_PATH_TAB, hostTabActive())).toMatchObject({
			ok: false,
			code: "no_workspace",
		});
		// A local tab still resolves it in its workspace, and refuses an escape.
		expect(await existingLocalPath("notes.md", "t-local", hostTabActive())).toEqual({
			ok: true,
			path: path.join(dir, "notes.md"),
		});
		expect(await existingLocalPath("../x", "t-local", hostTabActive())).toMatchObject({
			ok: false,
			code: "path_escapes_workspace",
		});
	});
});

it("resolves the shown local tab from the restored pool and keeps another window and a paired tab separate", async () => {
	const id = hub().nextId();
	const asks = vi.fn((method: string) => (method === "facts" ? { peer: { cwd: "/host/project" } } : null));
	const remoteRead = vi.fn((call: CoreIpcPortCall) => call.args);
	const native = vi.fn((_method: string, _args: Record<string, unknown>) => null);
	const port = new CorePort({ remoteRead });
	const own = path.join(dir, "own");
	const other = path.join(dir, "other");
	mkdirSync(own);
	mkdirSync(other);
	writeFileSync(path.join(own, "note"), "own");
	writeFileSync(path.join(own, "clip.wav"), "sound");
	writeFileSync(path.join(other, "note"), "other");
	const stopShell = await playShell(dir, native);
	await core().call("fs.ipcPort", { port: port.id });
	hub().open(id, "pool", {}, { ask: asks, item: () => {}, lost: () => {} });
	try {
		hub().call(id, "seed", {
			tabs: [
				{ win: 1, tab: "local", cwd: own },
				{ win: 2, tab: "foreign", cwd: other },
				{ win: 3, tab: "peer", cwd: own, device: "peer" },
				{ win: -7, tab: "web-peer", cwd: own, device: "peer" },
			],
		});
		hub().call(id, "setWindowCwd", { win: 4, cwd: other, register: true });
		const invoke = async (win: number, channel: string, args: unknown[], connId?: string) =>
			(
				await core().call<{ value: Record<string, unknown> }>("ipc.call", {
					caller: {
						key: connId ?? `w${win}`,
						window: win,
						connId: connId ?? null,
						deviceId: connId ? "phone" : null,
					},
					dir: "invoke",
					channel,
					args,
				})
			).result.value;
		const read = (win: number, tabId?: string) => invoke(win, "fs:read", [{ path: "note", tabId }]);
		expect(await read(1)).toMatchObject({ ok: true, content: "own" });
		expect(await read(2, "foreign")).toMatchObject({ ok: true, content: "other" });
		expect(await read(1, "foreign")).toMatchObject({ ok: false, code: "no_workspace" });
		expect(await read(4)).toMatchObject({ ok: true, content: "other" });
		expect(await invoke(3, "system:open-path", [path.join(own, "note")])).toMatchObject({
			ok: false,
			code: "remote_path_native",
		});
		expect(
			await invoke(-7, "system:reveal-path", [path.join(own, "note"), THIS_COMPUTER_PATH_TAB], "web"),
		).toMatchObject({ ok: false, code: "remote_path_native" });
		expect(await invoke(3, "fs:list", [{ path: "src", cwd: other }])).toMatchObject({
			ok: false,
			code: "remote_unknown_device",
			entries: [],
		});
		expect(remoteRead).not.toHaveBeenCalled();
		await invoke(3, "fs:read-image", [{ path: "photo.png", cwd: other }]);
		expect(remoteRead.mock.calls[0][0].args?.slice(0, 4)).toEqual([
			"fs.readImage",
			{ path: "photo.png" },
			"peer",
			"peer",
		]);
		expect(await invoke(1, "fs:save-copy", [{ path: "missing.txt" }])).toMatchObject({
			ok: false,
			code: "file_not_found",
		});
		expect(native).not.toHaveBeenCalled();
		expect(await invoke(1, "fs:save-copy", [{ path: "note" }])).toEqual({ ok: false, cancelled: true });
		expect(native.mock.calls).toEqual([["fs.saveDestination", { wc: 1, defaultPath: "note" }]]);
		native.mockClear();
		mkdirSync(path.join(own, "dest"));
		const opId = "shared-move-receipt";
		const mutate = (mutation: unknown) => invoke(1, "fs:mutate", [{ mutation }]);
		const moved = await mutate({ op: "move", opId, items: [{ path: "note", parent: "dest" }] });
		expect(moved).toMatchObject({
			ok: true,
			moves: [{ path: "note", to: "dest/note", id: expect.any(String), parentId: expect.any(String) }],
		});
		expect(await mutateWorkspace(own, { op: "moveResult", opId }, vi.fn())).toEqual(moved);
		expect(await mutate({ op: "trash", path: "../other/note" })).toMatchObject({
			ok: false,
			code: "path_escapes_workspace",
		});
		expect(native).not.toHaveBeenCalled();
		const trashed = await mutate({ op: "trash", path: "dest/note" });
		expect(trashed).toMatchObject({ ok: true, path: "dest/note" });
		expect(trashed).not.toHaveProperty("trashPath");
		expect(native.mock.calls).toEqual([["shell.trashItem", { path: path.join(own, "dest", "note") }]]);
		const media = await invoke(1, "fs:media-stream", [{ path: "clip.wav" }]);
		expect(media).toMatchObject({ ok: true, mime: "audio/wav", url: expect.stringMatching(/^momo-media:\/\//) });
		expect(media).not.toHaveProperty("abs");
		await core().call("ipc.call", {
			caller: { key: "w1", window: 1 },
			channel: "fs:media-release",
			dir: "send",
			args: [media.url],
		});
		const stream = await invoke(4, "fs:media-stream", [{ path: path.join(own, "clip.wav") }]);
		const status = async () =>
			(await core().call<{ status: number }>("fs.media.open", { url: stream.url })).result.status;
		expect(await status()).toBe(200);
		hub().call(id, "windowClosed", { win: 4 });
		expect(await status()).toBe(404);
		await expect(invoke(4, "fs:media-stream", [{ path: path.join(own, "clip.wav") }])).rejects.toThrow(
			"The media window closed",
		);
		expect(asks.mock.calls.map(([method]) => method)).toEqual(["facts"]);
	} finally {
		stopShell();
		hub().close(id);
		port.close();
	}
});

it("reads a paired tab through its host using the pool's directory", async () => {
	const rig = new DevicesRig();
	const pool = hub().nextId();
	const cwd = "/host/project";
	try {
		const { b, hostId } = await rig.connected();
		const reply = { ok: true, entries: [{ name: "note", dir: false }] };
		b.services.call.mockImplementation(async (_peer, method) => (method === "fs.list" ? reply : null));
		await core().call("ipc.start", { policy: IPC_POLICY, userData: dir });
		hub().open(
			pool,
			"pool",
			{},
			{
				ask: method => (method === "facts" ? { peer: { cwd } } : null),
				item: () => {},
				lost: () => {},
			},
		);
		hub().call(pool, "seed", { tabs: [{ win: 1, tab: "peer", cwd, device: hostId }] });
		const result = await core().call<{ value: unknown }>("ipc.call", {
			caller: { key: "w1", window: 1 },
			dir: "invoke",
			channel: "fs:list",
			args: [{ path: "src", cwd: "/unselected", device: "another", rtab: "other" }],
		});
		expect(result.result.value).toEqual(reply);
		expect(b.services.call.mock.calls.find(([, method]) => method === "fs.list")?.[2]).toEqual({
			path: "src",
			cwd,
			rtab: "peer",
		});
	} finally {
		hub().close(pool);
		await rig.dispose();
	}
});
