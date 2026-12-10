import * as fs from "node:fs";
import * as path from "node:path";
import { describe, expect, it } from "vitest";
import appCompatibility from "../shared/app-compatibility.json";
import {
	checkLocalBuild,
	checkPickedPath,
	dataFormatOf,
	type LocalBuildManifest,
	type RunningBuild,
	WINDOWS_SETUP_PAYLOAD_ARCH,
	windowsManifest,
} from "./local-build-core";

const STEPS = [
	{ format: 1, since: "0.0.0" },
	{ format: 2, since: "0.5.0" },
];

const mac = (over: Partial<LocalBuildManifest> = {}): LocalBuildManifest => ({
	platform: "mac",
	identity: "com.seuput.momo",
	version: "0.6.0",
	archs: ["arm64"],
	minimumSystemVersion: "14.0.0",
	...over,
});

const runningMac = (over: Partial<RunningBuild> = {}): RunningBuild => ({
	platform: "mac",
	arch: "arm64",
	version: "0.5.2",
	identity: "com.seuput.momo",
	systemVersion: "15.1.0",
	dataFormatSeen: 2,
	...over,
});

describe("the picked path", () => {
	it("takes only an absolute path to this platform's updater package", () => {
		expect(checkPickedPath("/Users/me/dist/momo-0.3.0-arm64.dmg", "mac")).toBeUndefined();
		expect(checkPickedPath("/Users/me/dist/MOMO.DMG", "mac")).toBeUndefined();
		expect(checkPickedPath("C:\\Users\\me\\dist\\momo-0.3.0-setup.exe", "windows")).toBeUndefined();
		expect(checkPickedPath("D:/builds/momo-setup.exe", "windows")).toBeUndefined();
	});

	it("refuses traversal, relative, device, UNC, NUL and other packages", () => {
		for (const picked of [
			"/Users/me/../../etc/momo.dmg",
			"/Users/me/./momo.dmg",
			"dist/momo.dmg",
			"../momo.dmg",
			"/Users/me/momo.app",
			"/Users/me/momo.zip",
			"/Users/me/momo.exe",
			"/Users/me/mo\0mo.dmg",
			"",
			42,
			undefined,
		]) {
			expect(checkPickedPath(picked, "mac"), String(picked)).toBe("path");
		}
		for (const picked of [
			"C:\\Users\\me\\..\\momo-setup.exe",
			"\\\\server\\share\\momo-setup.exe",
			"\\\\?\\C:\\momo-setup.exe",
			"\\\\.\\PhysicalDrive0\\momo.exe",
			"momo-setup.exe",
			"C:momo-setup.exe",
			"C:\\Users\\me\\momo.dmg",
			"C:\\Users\\me\\momo.msi",
		]) {
			expect(checkPickedPath(picked, "windows"), picked).toBe("path");
		}
	});
});

describe("data format", () => {
	it("is the newest step at or before a version, and unusable tables or versions refuse", () => {
		expect(dataFormatOf("0.4.9", STEPS)).toBe(1);
		expect(dataFormatOf("0.5.0", STEPS)).toBe(2);
		expect(dataFormatOf("0.5.0-beta.1", STEPS)).toBe(1);
		expect(dataFormatOf("1.0.0", STEPS)).toBe(2);
		expect(dataFormatOf("not a version", STEPS)).toBeUndefined();
		expect(dataFormatOf("1.0.0", [{ format: 0, since: "0.0.0" }])).toBeUndefined();
		expect(dataFormatOf("1.0.0", [])).toBeUndefined();
	});

	it("ships a table whose every version has a format", () => {
		expect(dataFormatOf("0.0.1", appCompatibility.dataFormats)).toBe(1);
		const pkg = JSON.parse(fs.readFileSync(path.join(__dirname, "../../package.json"), "utf8")) as {
			version: string;
		};
		expect(dataFormatOf(pkg.version, appCompatibility.dataFormats)).toBeGreaterThanOrEqual(1);
	});
});

describe("checkLocalBuild", () => {
	it("passes a newer Momo build for this platform, CPU and macOS", () => {
		expect(checkLocalBuild(mac(), runningMac(), STEPS)).toEqual({ ok: true, version: "0.6.0", arch: "arm64" });
		// A universal build runs on either CPU.
		expect(checkLocalBuild(mac({ archs: ["x64", "arm64"] }), runningMac({ arch: "x64" }), STEPS)).toMatchObject({
			ok: true,
			arch: "x64",
		});
	});

	it("refuses another CPU: x64 on arm64 and arm64 on x64", () => {
		expect(checkLocalBuild(mac({ archs: ["x64"] }), runningMac({ arch: "arm64" }), STEPS)).toMatchObject({
			ok: false,
			reason: "arch",
		});
		expect(checkLocalBuild(mac({ archs: ["arm64"] }), runningMac({ arch: "x64" }), STEPS)).toMatchObject({
			ok: false,
			reason: "arch",
		});
		const win = { ...mac(), platform: "windows" as const, identity: "Momo", archs: ["arm64"] };
		const runningWin = { ...runningMac(), platform: "windows" as const, identity: "Momo", arch: "x64" };
		expect(checkLocalBuild(win, runningWin, STEPS)).toMatchObject({ ok: false, reason: "arch" });
	});

	it("refuses a package for the other OS", () => {
		const windowsOnMac = { ...mac(), platform: "windows" as const };
		expect(checkLocalBuild(windowsOnMac, runningMac(), STEPS)).toMatchObject({ ok: false, reason: "platform" });
		const runningWin = { ...runningMac(), platform: "windows" as const };
		expect(checkLocalBuild(mac(), runningWin, STEPS)).toMatchObject({ ok: false, reason: "platform" });
	});

	it("refuses the version already running, whatever its build metadata", () => {
		for (const version of ["0.5.2", "0.5.2+local.7"]) {
			expect(checkLocalBuild(mac({ version }), runningMac(), STEPS)).toMatchObject({
				ok: false,
				reason: "same-version",
			});
		}
	});

	it("refuses an older build whose data format is below what this data already has", () => {
		expect(checkLocalBuild(mac({ version: "0.4.0" }), runningMac({ dataFormatSeen: 2 }), STEPS)).toMatchObject({
			ok: false,
			reason: "data-format",
		});
		// The data was never migrated past format 1: an older build of that format may open it.
		expect(
			checkLocalBuild(mac({ version: "0.4.0" }), runningMac({ version: "0.4.5", dataFormatSeen: 1 }), STEPS),
		).toEqual({ ok: true, version: "0.4.0", arch: "arm64" });
		// A newer build migrates forward itself, even past formats this one knows.
		expect(checkLocalBuild(mac({ version: "0.9.0" }), runningMac({ dataFormatSeen: 7 }), STEPS)).toMatchObject({
			ok: true,
		});
		// An unusable table refuses every older build.
		expect(checkLocalBuild(mac({ version: "0.4.0" }), runningMac({ dataFormatSeen: 1 }), [])).toMatchObject({
			ok: false,
			reason: "data-format",
		});
	});

	it("refuses another app, a missing version or CPU, and a macOS the Mac does not run", () => {
		expect(checkLocalBuild(mac({ identity: "com.example.other" }), runningMac(), STEPS)).toMatchObject({
			reason: "identity",
		});
		expect(checkLocalBuild(mac({ identity: undefined }), runningMac(), STEPS)).toMatchObject({ reason: "identity" });
		for (const version of [undefined, "", "0.6", "v0.6.0", "0.6.0 beta"]) {
			expect(checkLocalBuild(mac({ version }), runningMac(), STEPS), String(version)).toMatchObject({
				reason: "malformed",
			});
		}
		expect(checkLocalBuild(mac({ archs: [] }), runningMac(), STEPS)).toMatchObject({ reason: "malformed" });
		expect(checkLocalBuild(mac({ minimumSystemVersion: "16.0.0" }), runningMac(), STEPS)).toMatchObject({
			reason: "system",
		});
		expect(checkLocalBuild(mac({ minimumSystemVersion: undefined }), runningMac(), STEPS)).toMatchObject({
			reason: "system",
		});
		expect(checkLocalBuild(mac(), runningMac({ systemVersion: undefined }), STEPS)).toMatchObject({
			reason: "system",
		});
	});
});

describe("a Windows setup's manifest", () => {
	const facts = { machine: "i386", productName: "Momo", productVersion: "0.3.0-beta.1", fixedVersion: "0.3.0" };
	it("checks the packaged CPU and agreement of both product versions", () => {
		expect(windowsManifest(facts)).toEqual({
			platform: "windows",
			identity: "Momo",
			version: facts.productVersion,
			archs: [WINDOWS_SETUP_PAYLOAD_ARCH],
		});
		expect(windowsManifest({ ...facts, machine: "arm64" }).archs).toEqual(["arm64"]);
		expect(windowsManifest({ ...facts, machine: "0x1c0" }).archs).toEqual([]);
		expect(windowsManifest({ ...facts, productVersion: "9.9.9" }).version).toBeUndefined();
		expect(windowsManifest({ ...facts, productVersion: null, fixedVersion: null }).version).toBeUndefined();
	});
	it("is the only Windows CPU Momo packages (else the NSIS stub's payload must be read instead)", () => {
		const config = fs.readFileSync(path.join(__dirname, "../../electron-builder.win.yml"), "utf8");
		const archs = [...config.matchAll(/^\s*arch:\s*\[([^\]]*)\]/gm)].map(match => match[1]?.trim());
		expect(archs).toEqual([WINDOWS_SETUP_PAYLOAD_ARCH]);
	});
});
