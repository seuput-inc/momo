import * as fs from "node:fs";
import { createRequire } from "node:module";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { parse } from "yaml";
import { copyResources, NOT_SHIPPED, RESOURCE_COPIES } from "./package-mac";

// Preview runs the browser installed on the computer (Chrome, Edge or Chromium): no package carries one again.
const require = createRequire(import.meta.url);
type PackContext = {
	electronPlatformName: string;
	appOutDir: string;
	packager: { appInfo: { productFilename: string } };
};
const { checkLicenses, checkNoBundledBrowser } = require("./after-pack.cjs") as {
	checkLicenses: (context: PackContext) => Promise<void>;
	checkNoBundledBrowser: (context: PackContext) => Promise<void>;
};
// electron-builder's own extraResources step: the matchers electron-builder.win.yml makes and the copy it runs.
const { copyFiles, getFileMatchers } = require("app-builder-lib/out/fileMatcher") as {
	getFileMatchers: (
		config: unknown,
		name: "extraResources",
		destination: string,
		options: {
			macroExpander: (text: string) => string;
			customBuildOptions: object;
			globalOutDir: string;
			defaultSrc: string;
		},
	) => { from: string }[] | null;
	copyFiles: (matchers: { from: string }[], transformer: null, isUseHardLink: boolean) => Promise<unknown>;
};
const root = path.join(import.meta.dirname, "..");

const folders: string[] = [];
function folder(): string {
	const dir = fs.mkdtempSync(path.join(os.tmpdir(), "after-pack-"));
	folders.push(dir);
	return dir;
}
function file(at: string) {
	fs.mkdirSync(path.dirname(at), { recursive: true });
	fs.writeFileSync(at, "");
}
afterEach(() => {
	for (const dir of folders.splice(0)) fs.rmSync(dir, { recursive: true, force: true });
});
const context = (electronPlatformName: string, appOutDir: string) => ({
	electronPlatformName,
	appOutDir,
	packager: { appInfo: { productFilename: "Momo" } },
});

describe("checkNoBundledBrowser", () => {
	it("passes a package with no browser in it", async () => {
		const mac = folder();
		file(path.join(mac, "Momo.app", "Contents", "Resources", "momo-bin", "momo-core"));
		await expect(checkNoBundledBrowser(context("darwin", mac))).resolves.toBeUndefined();
		const win = folder();
		file(path.join(win, "resources", "momo-bin", "momo-core.exe"));
		await expect(checkNoBundledBrowser(context("win32", win))).resolves.toBeUndefined();
	});

	it("fails the old preview-browser folder and Brave anywhere in the package", async () => {
		const mac = folder();
		fs.mkdirSync(path.join(mac, "Momo.app", "Contents", "Resources", "preview-browser"), { recursive: true });
		await expect(checkNoBundledBrowser(context("darwin", mac))).rejects.toThrow(/preview-browser/);
		const nested = folder();
		file(
			path.join(
				nested,
				"Momo.app",
				"Contents",
				"Resources",
				"vendor",
				"Brave Browser.app",
				"Contents",
				"Info.plist",
			),
		);
		await expect(checkNoBundledBrowser(context("darwin", nested))).rejects.toThrow(/Brave Browser\.app/);
		const win = folder();
		file(path.join(win, "resources", "vendor", "win32-x64", "Brave.exe"));
		await expect(checkNoBundledBrowser(context("win32", win))).rejects.toThrow(/Brave\.exe/);
	});
});

describe("the package inputs", () => {
	const browser = /preview-browser|brave/i;

	it("copy no browser into the macOS bundle", () => {
		expect(RESOURCE_COPIES.filter(pair => pair.some(entry => browser.test(entry)))).toEqual([]);
	});

	it("copy no browser into the Windows package", () => {
		const config = parse(fs.readFileSync(path.join(root, "electron-builder.win.yml"), "utf8")) as {
			extraResources?: ({ from: string; to: string } | string)[];
			files?: unknown[];
		};
		const entries = JSON.stringify([config.extraResources ?? [], config.files ?? []]);
		expect(entries).not.toMatch(browser);
	});

	it("leave no step that downloads or stages a browser", () => {
		for (const gone of [
			"scripts/stage-preview-browser.ts",
			"resources/preview-browser.json",
			".github/actions/stage-preview-browser",
		])
			expect(fs.existsSync(path.join(root, gone)), gone).toBe(false);
		const manifest = JSON.parse(fs.readFileSync(path.join(root, "package.json"), "utf8")) as {
			scripts: Record<string, string>;
		};
		expect(Object.entries(manifest.scripts).filter(([, run]) => /preview-browser/i.test(run))).toEqual([]);
	});
});

describe("the notices in the package", () => {
	// What the notices step copies on each platform; the rest of the package is staged by the builds.
	const notices = ["LICENSE", "NOTICE", "THIRD_PARTY_NOTICES.txt", "LICENSES"];
	const licenses = path.join(root, "LICENSES");
	const macResources = (mac: string) => path.join(mac, "Momo.app", "Contents", "Resources");
	const copyMac = (mac: string) =>
		copyResources(
			root,
			macResources(mac),
			RESOURCE_COPIES.filter(([from]) => notices.includes(from)),
		);

	it("hold every license text THIRD_PARTY_NOTICES.txt names and no crate list, alike on macOS and Windows", async () => {
		const mac = folder();
		copyMac(mac);
		await expect(checkLicenses(context("darwin", mac))).resolves.toBeUndefined();

		const win = folder();
		const config = parse(fs.readFileSync(path.join(root, "electron-builder.win.yml"), "utf8"));
		const matchers = getFileMatchers(config, "extraResources", path.join(win, "resources"), {
			macroExpander: text => text,
			customBuildOptions: {},
			globalOutDir: path.join(root, "dist"),
			defaultSrc: root,
		});
		const copies = (matchers ?? []).filter(matcher => notices.includes(path.relative(root, matcher.from)));
		expect(copies).toHaveLength(notices.length);
		await copyFiles(copies, null, false);
		await expect(checkLicenses(context("win32", win))).resolves.toBeUndefined();

		const lists = fs.readdirSync(licenses).filter(name => NOT_SHIPPED.has(`LICENSES/${name}`));
		expect(lists).toHaveLength(NOT_SHIPPED.size);
		const shipped = fs
			.readdirSync(licenses)
			.filter(name => !lists.includes(name))
			.sort();
		expect(fs.readdirSync(path.join(macResources(mac), "LICENSES")).sort()).toEqual(shipped);
		expect(fs.readdirSync(path.join(win, "resources", "LICENSES")).sort()).toEqual(shipped);
	});

	it("fail a package that carries a crate list or lacks a license text the notices name", async () => {
		const mac = folder();
		copyMac(mac);
		const packed = path.join(macResources(mac), "LICENSES");
		fs.copyFileSync(
			path.join(licenses, "momo-tauri-dependencies.txt"),
			path.join(packed, "momo-tauri-dependencies.txt"),
		);
		await expect(checkLicenses(context("darwin", mac))).rejects.toThrow(/momo-tauri-dependencies\.txt/);
		fs.rmSync(path.join(packed, "momo-tauri-dependencies.txt"));
		fs.rmSync(path.join(packed, "MIT-orca.txt"));
		await expect(checkLicenses(context("darwin", mac))).rejects.toThrow(/lacks MIT-orca\.txt/);
	});
});
