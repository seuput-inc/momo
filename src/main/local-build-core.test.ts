import * as fs from "node:fs";
import * as path from "node:path";
import { describe, expect, it } from "vitest";
import appCompatibility from "../shared/app-compatibility.json";
import {
	checkLocalBuild,
	checkPickedFile,
	checkPickedPath,
	dataFormatOf,
	type LocalBuildManifest,
	nextDataFormatRecord,
	parseDataFormatRecord,
	type RunningBuild,
	readPeFacts,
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

	it("takes a plain file of a sane size and refuses links, folders and empty files", () => {
		expect(checkPickedFile({ isFile: true, isSymbolicLink: false, size: 200_000_000 })).toBeUndefined();
		expect(checkPickedFile({ isFile: false, isSymbolicLink: true, size: 10 })).toBe("path");
		expect(checkPickedFile({ isFile: true, isSymbolicLink: true, size: 10 })).toBe("path");
		expect(checkPickedFile({ isFile: false, isSymbolicLink: false, size: 10 })).toBe("path");
		expect(checkPickedFile({ isFile: true, isSymbolicLink: false, size: 0 })).toBe("path");
		expect(checkPickedFile({ isFile: true, isSymbolicLink: false, size: 3 * 1024 ** 3 })).toBe("path");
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

	it("records only upward and reads only a whole record", () => {
		expect(nextDataFormatRecord(undefined, 1)).toBe(1);
		expect(nextDataFormatRecord(3, 2)).toBe(3);
		expect(nextDataFormatRecord(1, 2)).toBe(2);
		expect(parseDataFormatRecord('{"format":2,"version":"0.5.0"}')).toBe(2);
		for (const raw of ["", "{", "null", '{"format":"2"}', '{"format":0}', '{"format":1.5}']) {
			expect(parseDataFormatRecord(raw), raw).toBeUndefined();
		}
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

/* ------------------------------------------------------------------ PE builder */

/** A UTF-16LE, NUL-terminated string. */
const wide = (text: string): number[] => [...Buffer.from(`${text}\0`, "utf16le")];
const pad4 = (bytes: number[]): number[] => [...bytes, ...new Array((4 - (bytes.length % 4)) % 4).fill(0)];
const u16 = (n: number): number[] => [n & 0xff, (n >> 8) & 0xff];
const u32 = (n: number): number[] => [n & 0xff, (n >>> 8) & 0xff, (n >>> 16) & 0xff, (n >>> 24) & 0xff];

/** One version-info block: header, key, aligned value, aligned children. */
function block(key: string, value: number[], type: number, valueLength: number, children: number[][] = []): number[] {
	const head = pad4([0, 0, ...u16(valueLength), ...u16(type), ...wide(key)]);
	const body = pad4([...head, ...value]);
	const all = [...body, ...children.flat()];
	const length = u16(all.length);
	all[0] = length[0] ?? 0;
	all[1] = length[1] ?? 0;
	return pad4(all);
}

function versionInfo(strings: Record<string, string>, fixed: [number, number, number, number]): number[] {
	const fixedInfo = [
		...u32(0xfeef04bd),
		...u32(0x10000),
		...u32((fixed[0] << 16) | fixed[1]),
		...u32((fixed[2] << 16) | fixed[3]),
		...u32((fixed[0] << 16) | fixed[1]),
		...u32((fixed[2] << 16) | fixed[3]),
		...new Array(28).fill(0),
	];
	const entries = Object.entries(strings).map(([key, text]) => block(key, wide(text), 1, text.length + 1));
	const table = block("040904b0", [], 1, 0, entries);
	const stringFileInfo = block("StringFileInfo", [], 1, 0, [table]);
	const varFileInfo = block("VarFileInfo", [], 1, 0, [block("Translation", u32(0x04b00409), 0, 4)]);
	return block("VS_VERSION_INFO", fixedInfo, 0, 52, [stringFileInfo, varFileInfo]);
}

/** A minimal PE32 file: headers, one `.rsrc` section holding RT_VERSION → name 1 → language 1033. */
function peFile(machine: number, info: number[] | null): Uint8Array {
	const peAt = 0x80;
	const optionalSize = 224;
	const sectionTable = peAt + 4 + 20 + optionalSize;
	const rsrcRaw = 0x400;
	const rsrcRva = 0x2000;
	// Resource tree: three directories with one entry each, a data entry, then the version info.
	const dir = (entry: number[]) => [...new Array(12).fill(0), ...u16(0), ...u16(1), ...entry];
	const typeDir = dir([...u32(16), ...u32(0x80000000 | 24)]);
	const nameDir = dir([...u32(1), ...u32(0x80000000 | 48)]);
	const langDir = dir([...u32(1033), ...u32(72)]);
	const data = info ?? [];
	const dataEntry = [...u32(rsrcRva + 88), ...u32(data.length), ...u32(0), ...u32(0)];
	const rsrc = [...typeDir, ...nameDir, ...langDir, ...dataEntry, ...data];
	const file = new Uint8Array(rsrcRaw + rsrc.length);
	file.set([0x4d, 0x5a], 0);
	file.set(u32(peAt), 0x3c);
	file.set([0x50, 0x45, 0, 0], peAt);
	file.set([...u16(machine), ...u16(1), ...new Array(12).fill(0), ...u16(optionalSize), ...u16(0x102)], peAt + 4);
	const optional = peAt + 24;
	file.set(u16(0x10b), optional);
	file.set(u32(16), optional + 92);
	if (info) file.set([...u32(rsrcRva), ...u32(rsrc.length)], optional + 96 + 16);
	file.set(
		[...[...Buffer.from(".rsrc\0\0\0")], ...u32(rsrc.length), ...u32(rsrcRva), ...u32(rsrc.length), ...u32(rsrcRaw)],
		sectionTable,
	);
	file.set(rsrc, rsrcRaw);
	return file;
}

describe("a Windows setup's headers", () => {
	const momo = versionInfo(
		{ ProductName: "Momo", ProductVersion: "0.3.0-beta.1", FileVersion: "0.3.0.0" },
		[0, 3, 0, 0],
	);

	it("reads the machine, the product name and both versions", () => {
		expect(readPeFacts(peFile(0x14c, momo))).toEqual({
			machine: "i386",
			productName: "Momo",
			productVersion: "0.3.0-beta.1",
			fixedVersion: "0.3.0",
		});
		expect(readPeFacts(peFile(0x8664, momo)).machine).toBe("x64");
		expect(readPeFacts(peFile(0xaa64, momo)).machine).toBe("arm64");
	});

	it("turns an NSIS stub into the x64 build Momo's Windows packaging makes, and a native setup into its own CPU", () => {
		expect(windowsManifest(readPeFacts(peFile(0x14c, momo)))).toEqual({
			platform: "windows",
			identity: "Momo",
			version: "0.3.0-beta.1",
			archs: [WINDOWS_SETUP_PAYLOAD_ARCH],
		});
		expect(windowsManifest(readPeFacts(peFile(0xaa64, momo))).archs).toEqual(["arm64"]);
		expect(windowsManifest(readPeFacts(peFile(0x1c0, momo))).archs).toEqual([]);
	});

	it("takes a setup whose two versions disagree, or that has none, as unreadable", () => {
		const tampered = versionInfo({ ProductName: "Momo", ProductVersion: "9.9.9" }, [0, 3, 0, 0]);
		expect(windowsManifest(readPeFacts(peFile(0x14c, tampered))).version).toBeUndefined();
		const unnamed = windowsManifest(readPeFacts(peFile(0x14c, null)));
		expect(unnamed).toMatchObject({ identity: undefined, version: undefined });
	});

	it("reads nothing from a file that is no PE or is cut short, and never reads past its end", () => {
		const whole = peFile(0x14c, momo);
		for (const bytes of [
			new Uint8Array(0),
			Buffer.from("not a setup"),
			whole.subarray(0, 0x90),
			whole.subarray(0, 0x420),
		]) {
			const facts = readPeFacts(bytes);
			expect(facts.productName).toBeUndefined();
			expect(facts.productVersion).toBeUndefined();
		}
		const loop = new Uint8Array(whole);
		// A version block claiming more bytes than the resource holds.
		loop[0x400 + 88] = 0xff;
		loop[0x400 + 89] = 0xff;
		expect(() => readPeFacts(loop)).not.toThrow();
	});

	it("is the only Windows CPU Momo packages (else the NSIS stub's payload must be read instead)", () => {
		const config = fs.readFileSync(path.join(__dirname, "../../electron-builder.win.yml"), "utf8");
		const archs = [...config.matchAll(/^\s*arch:\s*\[([^\]]*)\]/gm)].map(match => match[1]?.trim());
		expect(archs).toEqual([WINDOWS_SETUP_PAYLOAD_ARCH]);
	});
});
