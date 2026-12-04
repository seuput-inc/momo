import {
	mkdirSync,
	mkdtempSync,
	readFileSync,
	realpathSync,
	rmSync,
	symlinkSync,
	truncateSync,
	writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join, relative, sep } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
	WEB_DEVICE_CHANNELS,
	WEB_HOST_CHANNELS,
	type WebBlobOpenResult,
	type WebHostListing,
	type WebHostSaveResult,
} from "../../shared/web-host";
import { FS_BINARY_LOCAL_MAX_BYTES } from "../workspace-fs";
import { BlobStore } from "./blobs";
import type { WebDevice } from "./devices-store";
import { createHostActions, DEVICE_UI_PREFS_MAX_BYTES } from "./host-actions";
import { UploadStore } from "./uploads";
import type { WebCallContext } from "./ws-router";

let home: string;
beforeEach(() => {
	// A listing names folders by their real path (macOS's temp folder is under `/private`).
	home = realpathSync(mkdtempSync(join(tmpdir(), "web-host-")));
});
afterEach(() => rmSync(home, { recursive: true, force: true }));

function rig(cwd: string | null = null) {
	const blobs = new BlobStore();
	let uiPrefs: Record<string, unknown> = { theme: "dark" };
	const spies = {
		openPath: vi.fn(async () => {}),
		reveal: vi.fn(),
		openPageExternal: vi.fn(async () => {}),
		setUiPrefs: vi.fn((_deviceId: string, prefs: Record<string, unknown>) => {
			uiPrefs = prefs;
			return true;
		}),
		modelsRead: vi.fn(async () => ({
			path: "/agent/models.yml",
			text: "providers: {}\n",
			exists: true,
			stamp: "s1",
		})),
		modelsWrite: vi.fn(async (_text: string, _stamp: string) => "s2"),
	};
	const table = createHostActions({
		devices: {
			get: deviceId => ({ deviceId, uiPrefs }) as unknown as WebDevice,
			setUiPrefs: spies.setUiPrefs,
		},
		userData: home,
		blobs,
		cwdFor: () => cwd,
		openPath: spies.openPath,
		reveal: spies.reveal,
		openPageExternal: spies.openPageExternal,
		models: { read: spies.modelsRead, write: spies.modelsWrite },
		homedir: () => home,
	});
	const context = {
		deviceId: "dev1",
		device: { deviceId: "dev1", uiPrefs: { theme: "dark" } } as unknown as WebDevice,
		win: {} as WebCallContext["win"],
	} satisfies WebCallContext;
	const call = async <T>(channel: string, ...args: unknown[]): Promise<T> => {
		const entry = table[channel];
		if (!entry) throw new Error(`no ${channel}`);
		return (await entry.handler(context, args)) as T;
	};
	return { table, call, blobs, ...spies };
}

describe("web-only channels", () => {
	it("declare the permission each needs: disk and blobs workspace, the host's screen desktop-control", () => {
		const { table } = rig();
		const permissions = Object.fromEntries(
			Object.entries(table).map(([channel, entry]) => [channel, entry.permission]),
		);
		expect(permissions).toEqual({
			[WEB_HOST_CHANNELS.LIST_DIRS]: "workspace",
			[WEB_HOST_CHANNELS.SAVE]: "workspace",
			[WEB_HOST_CHANNELS.OPEN]: "desktop-control",
			[WEB_HOST_CHANNELS.REVEAL]: "desktop-control",
			[WEB_HOST_CHANNELS.OPEN_EXTERNAL]: "desktop-control",
			[WEB_HOST_CHANNELS.BLOB_OPEN]: "workspace",
			[WEB_HOST_CHANNELS.BLOB_RELEASE]: "workspace",
			[WEB_HOST_CHANNELS.MODELS_CONFIG_READ]: "settings-write",
			[WEB_HOST_CHANNELS.MODELS_CONFIG_WRITE]: "settings-write",
			[WEB_DEVICE_CHANNELS.UI_PREFS_GET]: "device-self",
			[WEB_DEVICE_CHANNELS.UI_PREFS_SET]: "device-self",
		});
		expect(table[WEB_HOST_CHANNELS.LIST_DIRS]?.heavy).toBe(true);
	});
});

describe("host disk browser", () => {
	it("lists the home folder's folders first, hides dotfiles, and names the parent", async () => {
		mkdirSync(join(home, "b-dir"));
		mkdirSync(join(home, "a-dir"));
		mkdirSync(join(home, ".hidden"));
		writeFileSync(join(home, "file.txt"), "hello");
		const { call } = rig();
		const folders = await call<WebHostListing>(WEB_HOST_CHANNELS.LIST_DIRS);
		expect(folders).toMatchObject({ path: home, home, truncated: false });
		expect(folders.entries.map(entry => entry.name)).toEqual(["a-dir", "b-dir"]);
		const all = await call<WebHostListing>(WEB_HOST_CHANNELS.LIST_DIRS, { files: true });
		expect(all.entries.map(entry => [entry.name, entry.directory, entry.size])).toEqual([
			["a-dir", true, null],
			["b-dir", true, null],
			["file.txt", false, 5],
		]);
		const sub = await call<WebHostListing>(WEB_HOST_CHANNELS.LIST_DIRS, { path: join(home, "a-dir") });
		expect(sub.parent).toBe(home);
	});

	it("filters by name, follows symlinks to folders, and expands ~", async () => {
		mkdirSync(join(home, "Projects"));
		mkdirSync(join(home, "target"));
		symlinkSync(join(home, "target"), join(home, "link"), "junction");
		const { call } = rig();
		const found = await call<WebHostListing>(WEB_HOST_CHANNELS.LIST_DIRS, { path: "~", query: "PROJ" });
		expect(found.entries.map(entry => entry.name)).toEqual(["Projects"]);
		const all = await call<WebHostListing>(WEB_HOST_CHANNELS.LIST_DIRS, { path: "~/" });
		expect(all.entries.map(entry => entry.name)).toEqual(["link", "Projects", "target"]);
	});

	// The owner's v0.7.4 report: a folder picked from `/tmp/…` listed a second sidebar group beside `/private/tmp/…`.
	it.skipIf(process.platform === "win32")(
		"lists a folder reached through a symlink by its real path, so a folder picked from it is its tabs' spelling",
		async () => {
			mkdirSync(join(home, "real", "proj"), { recursive: true });
			symlinkSync(join(home, "real"), join(home, "link"), "dir");
			const { call } = rig();
			const listing = await call<WebHostListing>(WEB_HOST_CHANNELS.LIST_DIRS, { path: join(home, "link") });
			expect(listing.path).toBe(join(home, "real"));
			expect(listing.entries.map(entry => entry.path)).toEqual([join(home, "real", "proj")]);
		},
	);

	it("fails with a code for a relative path, a file and a missing folder, and refuses a malformed request", async () => {
		writeFileSync(join(home, "f"), "x");
		const { call } = rig();
		await expect(call(WEB_HOST_CHANNELS.LIST_DIRS, { path: "relative" })).rejects.toThrow("[not_absolute_path]");
		await expect(call(WEB_HOST_CHANNELS.LIST_DIRS, { path: join(home, "f") })).rejects.toThrow("[not_a_directory]");
		await expect(call(WEB_HOST_CHANNELS.LIST_DIRS, { path: join(home, "nope") })).rejects.toThrow("[file_not_found]");
		await expect(call(WEB_HOST_CHANNELS.LIST_DIRS, { files: "yes" })).rejects.toThrow("[invalid_content]");
	});
});

describe("saving on the computer", () => {
	it("writes base64 data into a folder, refusing to replace a file unless asked", async () => {
		const { call } = rig();
		const data = Buffer.from("hello").toString("base64");
		const saved = await call<WebHostSaveResult>(WEB_HOST_CHANNELS.SAVE, { dir: home, name: "a.txt", data });
		expect(saved).toEqual({ ok: true, path: join(home, "a.txt") });
		expect(readFileSync(join(home, "a.txt"), "utf8")).toBe("hello");
		const again = await call<WebHostSaveResult>(WEB_HOST_CHANNELS.SAVE, { dir: home, name: "a.txt", data });
		expect(again).toMatchObject({ ok: false, code: "exists" });
		const over = await call<WebHostSaveResult>(WEB_HOST_CHANNELS.SAVE, {
			dir: home,
			name: "a.txt",
			data: Buffer.from("new").toString("base64"),
			overwrite: true,
		});
		expect(over).toMatchObject({ ok: true });
		expect(readFileSync(join(home, "a.txt"), "utf8")).toBe("new");
	});

	it("copies one of the device's own uploads and refuses any other file", async () => {
		const uploads = new UploadStore({ userData: home });
		const upload = await uploads.store("dev1", "uploaded.bin", Buffer.from("bytes"));
		const other = await uploads.store("dev10", "foreign.bin", Buffer.from("other device"));
		const foreignHome = join(home, "foreign-profile");
		const otherProfile = new UploadStore({ userData: foreignHome });
		const foreign = await otherProfile.store("dev1", "foreign.bin", Buffer.from("other profile"));
		const secret = join(home, "secret.txt");
		writeFileSync(secret, "no");
		mkdirSync(join(home, "out"));
		const { call } = rig();
		const copied = await call<WebHostSaveResult>(WEB_HOST_CHANNELS.SAVE, {
			dir: join(home, "out"),
			name: "c.bin",
			uploadPath: upload.path,
		});
		expect(copied).toMatchObject({ ok: true });
		expect(readFileSync(join(home, "out", "c.bin"), "utf8")).toBe("bytes");
		const ownFolder = join(home, "web-uploads", "dev1");
		const escaped = ownFolder + sep + relative(ownFolder, other.path);
		for (const source of [
			{ uploadPath: secret },
			{ uploadPath: other.path, deviceId: "dev10" },
			{ uploadPath: upload.path.replace(`${sep}dev1${sep}`, `${sep}DEV1${sep}`) },
			{ uploadPath: escaped },
			{ uploadPath: ownFolder },
			{ uploadPath: foreign.path, userData: foreignHome },
		]) {
			const stolen = await call<WebHostSaveResult>(WEB_HOST_CHANNELS.SAVE, {
				dir: join(home, "out"),
				name: "c.bin",
				overwrite: true,
				...source,
			});
			expect(stolen).toMatchObject({ ok: false, code: "path_escapes_roots" });
		}
		expect(readFileSync(join(home, "out", "c.bin"), "utf8")).toBe("bytes");
	});

	it("refuses a name with a path in it, both or neither source, a relative folder and a file as the folder", async () => {
		writeFileSync(join(home, "f"), "x");
		const { call } = rig();
		const data = "aGk=";
		for (const name of ["../x", "a/b", "a\\b", "..", ".", " pad", "ctl\u0001"]) {
			expect(await call(WEB_HOST_CHANNELS.SAVE, { dir: home, name, data }), name).toMatchObject({
				ok: false,
				code: "invalid_name",
			});
		}
		expect(await call(WEB_HOST_CHANNELS.SAVE, { dir: home, name: "x" })).toMatchObject({
			ok: false,
			code: "invalid_content",
		});
		expect(await call(WEB_HOST_CHANNELS.SAVE, { dir: home, name: "x", data, uploadPath: "/x" })).toMatchObject({
			ok: false,
		});
		expect(await call(WEB_HOST_CHANNELS.SAVE, { dir: "rel", name: "x", data })).toMatchObject({
			ok: false,
			code: "not_absolute_path",
		});
		expect(await call(WEB_HOST_CHANNELS.SAVE, { dir: join(home, "f"), name: "x", data })).toMatchObject({
			ok: false,
			code: "not_a_directory",
		});
	});
});

describe("the host's screen", () => {
	it("opens and reveals an existing absolute path, and reports a missing one", async () => {
		const file = join(home, "doc.pdf");
		writeFileSync(file, "x");
		const { call, openPath, reveal } = rig();
		expect(await call(WEB_HOST_CHANNELS.OPEN, { path: file })).toEqual({ ok: true });
		expect(openPath).toHaveBeenCalledWith(file);
		expect(await call(WEB_HOST_CHANNELS.REVEAL, { path: "~/doc.pdf" })).toEqual({ ok: true });
		expect(reveal).toHaveBeenCalledWith(file);
		expect(await call(WEB_HOST_CHANNELS.OPEN, { path: join(home, "gone") })).toMatchObject({ ok: false });
		await expect(call(WEB_HOST_CHANNELS.OPEN, { path: "relative.txt" })).resolves.toMatchObject({ ok: false });
		expect(openPath).toHaveBeenCalledTimes(1);
	});

	it("routes page links through the page-only shell command", async () => {
		const { call, openPageExternal } = rig();
		await call(WEB_HOST_CHANNELS.OPEN_EXTERNAL, { url: "https://example.com/a" });
		await call(WEB_HOST_CHANNELS.OPEN_EXTERNAL, { url: "file:///etc/passwd" });
		await call(WEB_HOST_CHANNELS.OPEN_EXTERNAL, { url: "javascript:alert(1)" });
		expect(openPageExternal.mock.calls).toEqual([
			["https://example.com/a"],
			["file:///etc/passwd"],
			["javascript:alert(1)"],
		]);
	});
});

describe("blob URLs for host files", () => {
	it("opens an absolute file, and one relative to the tab's folder, with a sniffed type", async () => {
		const project = join(home, "project");
		mkdirSync(project);
		writeFileSync(join(project, "pic.png"), Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0]));
		const { call, blobs } = rig(project);
		const relative = await call<WebBlobOpenResult>(WEB_HOST_CHANNELS.BLOB_OPEN, { path: "pic.png" });
		expect(relative).toMatchObject({ ok: true, mime: "image/png", size: 10, name: "pic.png" });
		const absolute = await call<WebBlobOpenResult>(WEB_HOST_CHANNELS.BLOB_OPEN, {
			path: join(project, "pic.png"),
			download: true,
		});
		expect(absolute).toMatchObject({ ok: true });
		expect(await blobs.count()).toBe(2);
		if (relative.ok) {
			await call(WEB_HOST_CHANNELS.BLOB_RELEASE, relative.url);
			expect(await blobs.release("dev1", relative.url)).toBe(false);
		}
	});

	it("rejects an oversized file before granting the device a blob URL", async () => {
		const file = join(home, "large");
		writeFileSync(file, "");
		truncateSync(file, FS_BINARY_LOCAL_MAX_BYTES + 1);
		const { call, blobs } = rig();
		expect(await call(WEB_HOST_CHANNELS.BLOB_OPEN, { path: file })).toEqual({
			ok: false,
			error: "File too large",
			code: "file_too_large",
		});
		expect(await blobs.count()).toBe(0);
	});

	it("refuses a relative path that escapes the folder, a missing file, a folder and a relative path with no tab", async () => {
		const project = join(home, "project");
		mkdirSync(project);
		const { call } = rig(project);
		expect(await call(WEB_HOST_CHANNELS.BLOB_OPEN, { path: "../secret" })).toMatchObject({
			ok: false,
			code: "path_escapes_workspace",
		});
		expect(await call(WEB_HOST_CHANNELS.BLOB_OPEN, { path: "none.txt" })).toMatchObject({
			ok: false,
			code: "file_not_found",
		});
		expect(await call(WEB_HOST_CHANNELS.BLOB_OPEN, { path: project })).toMatchObject({
			ok: false,
			code: "file_not_found",
		});
		const lone = rig(null);
		expect(await lone.call(WEB_HOST_CHANNELS.BLOB_OPEN, { path: "a.txt" })).toMatchObject({
			ok: false,
			code: "no_workspace",
		});
	});
});

describe("the device's own preferences", () => {
	it("reads them and sets one key at a time into what the device has, capped in size", async () => {
		const { call, setUiPrefs } = rig();
		expect(await call(WEB_DEVICE_CHANNELS.UI_PREFS_GET)).toEqual({ theme: "dark" });
		await call(WEB_DEVICE_CHANNELS.UI_PREFS_SET, { key: "usagePopover", value: { mode: "compact" } });
		await call(WEB_DEVICE_CHANNELS.UI_PREFS_SET, { key: "sidebarVisible", value: false });
		expect(setUiPrefs).toHaveBeenLastCalledWith("dev1", {
			theme: "dark",
			usagePopover: { mode: "compact" },
			sidebarVisible: false,
		});
		await call(WEB_DEVICE_CHANNELS.UI_PREFS_SET, { key: "theme" });
		expect(setUiPrefs).toHaveBeenLastCalledWith("dev1", { usagePopover: { mode: "compact" }, sidebarVisible: false });
		await expect(
			call(WEB_DEVICE_CHANNELS.UI_PREFS_SET, { key: "big", value: "x".repeat(DEVICE_UI_PREFS_MAX_BYTES) }),
		).rejects.toThrow("[invalid_content]");
		// A whole record, as an older page sent it, is refused rather than read as a key.
		await expect(call(WEB_DEVICE_CHANNELS.UI_PREFS_SET, { theme: "light" })).rejects.toThrow("[invalid_content]");
		expect(setUiPrefs).toHaveBeenCalledTimes(3);
	});
});

describe("models.yml for the in-app editor", () => {
	it("hands over the file and saves a checked text, answering the new stamp", async () => {
		const { call, modelsRead, modelsWrite } = rig();
		expect(await call(WEB_HOST_CHANNELS.MODELS_CONFIG_READ)).toMatchObject({
			path: "/agent/models.yml",
			stamp: "s1",
		});
		expect(modelsRead).toHaveBeenCalledTimes(1);
		expect(await call(WEB_HOST_CHANNELS.MODELS_CONFIG_WRITE, { text: "providers: {}\n", stamp: "s1" })).toEqual({
			ok: true,
			stamp: "s2",
		});
		expect(modelsWrite).toHaveBeenCalledWith("providers: {}\n", "s1");
	});

	it("answers the reason instead of throwing when the parser or a newer file refuses the text", async () => {
		const { call, modelsWrite } = rig();
		modelsWrite.mockRejectedValueOnce(new Error("[invalid_content] models.yml: Nested mappings are not allowed"));
		expect(await call(WEB_HOST_CHANNELS.MODELS_CONFIG_WRITE, { text: "a: b: c", stamp: "s1" })).toEqual({
			ok: false,
			error: "models.yml: Nested mappings are not allowed",
			code: "invalid_content",
		});
		await expect(call(WEB_HOST_CHANNELS.MODELS_CONFIG_WRITE, { text: 5, stamp: "s1" })).rejects.toThrow(
			"[invalid_content]",
		);
	});
});
