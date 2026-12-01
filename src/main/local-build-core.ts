/**
 * The local build switch's rules (Settings › Updates & about, a developer's test of a build they made): what a
 * picked package must be before Momo copies it, what it must hold before it is staged, and the data format record
 * that keeps a build from opening data a newer one already migrated. Electron-free; `local-build.ts` does the file
 * work and hands the switch to the updater's own staging, start check and rollback.
 *
 * Everything here fails closed: a fact that cannot be read refuses the build.
 */

import * as path from "node:path";
import { WIN_DRIVE } from "../shared/session-path-match";
import { compareVersions } from "../shared/version";

export type LocalBuildPlatform = "mac" | "windows";

/** The refusals this module decides; `local-build.ts` adds `busy` and `unsupported`. */
export type LocalBuildCheckRefusal =
	| "path"
	| "malformed"
	| "identity"
	| "platform"
	| "arch"
	| "system"
	| "same-version"
	| "data-format";

/** The package each platform's updater installs: the DMG the relaunch mode stages, the NSIS setup Windows runs. */
export const LOCAL_BUILD_EXTENSION: Record<LocalBuildPlatform, string> = { mac: ".dmg", windows: ".exe" };

/** Bigger than any Momo installer will be; a larger file is not one. */
export const LOCAL_BUILD_MAX_BYTES = 2 * 1024 ** 3;

/**
 * The path a person picked, before anything opens it: absolute, without `.`/`..` steps, on this platform's
 * updater package, and on Windows a drive path (never a device or UNC path).
 */
export function checkPickedPath(picked: unknown, platform: LocalBuildPlatform): "path" | undefined {
	if (typeof picked !== "string" || picked.length === 0 || picked.length > 4096 || picked.includes("\0"))
		return "path";
	const flavor = platform === "windows" ? path.win32 : path.posix;
	if (!flavor.isAbsolute(picked)) return "path";
	if (platform === "windows" && !WIN_DRIVE.test(picked)) return "path";
	const steps = picked.split(platform === "windows" ? /[\\/]/ : "/");
	if (steps.some(step => step === "." || step === "..")) return "path";
	if (!picked.toLowerCase().endsWith(LOCAL_BUILD_EXTENSION[platform])) return "path";
	return undefined;
}

/** `lstat`/`fstat` facts of the picked file: a plain file (never a link, folder, pipe or device) of a sane size. */
export function checkPickedFile(stat: { isFile: boolean; isSymbolicLink: boolean; size: number }): "path" | undefined {
	if (stat.isSymbolicLink || !stat.isFile) return "path";
	if (stat.size <= 0 || stat.size > LOCAL_BUILD_MAX_BYTES) return "path";
	return undefined;
}

/* ------------------------------------------------------------------ data format */

/** `app-compatibility.json` `dataFormats`: the first version of each format of the data in `<userData>`. */
export interface DataFormatStep {
	format: number;
	since: string;
}

/**
 * The data format a version writes: the newest step at or before it. Undefined when the table is unusable or the
 * version cannot be ordered, which refuses the build.
 */
export function dataFormatOf(version: string, steps: readonly DataFormatStep[]): number | undefined {
	let found: DataFormatStep | undefined;
	for (const step of steps) {
		if (!Number.isInteger(step.format) || step.format < 1) return undefined;
		const order = compareVersions(version, step.since);
		if (order === null) return undefined;
		if (order >= 0 && (!found || step.format > found.format)) found = step;
	}
	return found?.format;
}

/** `<userData>/data-format.json`: the newest data format any build that started on this data wrote. */
export const DATA_FORMAT_FILE = "data-format.json";

export function parseDataFormatRecord(raw: string): number | undefined {
	try {
		const value: unknown = JSON.parse(raw);
		if (typeof value !== "object" || value === null) return undefined;
		const format = (value as Record<string, unknown>).format;
		return typeof format === "number" && Number.isInteger(format) && format >= 1 ? format : undefined;
	} catch {
		return undefined;
	}
}

/** The record after a healthy start of a build writing `own`: it only ever goes up. */
export function nextDataFormatRecord(recorded: number | undefined, own: number): number {
	return Math.max(recorded ?? 0, own);
}

/* -------------------------------------------------------------------- the check */

/** What a package holds, read from its image (macOS) or its PE headers (Windows); undefined = could not be read. */
export interface LocalBuildManifest {
	platform: LocalBuildPlatform;
	/** The bundle id (macOS) or the setup's ProductName (Windows). */
	identity: string | undefined;
	version: string | undefined;
	/** CPU types the build runs on (`arm64`, `x64`, …); empty = unknown. */
	archs: readonly string[];
	/** macOS: the bundle's `LSMinimumSystemVersion`. */
	minimumSystemVersion?: string | undefined;
}

/** The app that is running now and the data it sits on. */
export interface RunningBuild {
	platform: LocalBuildPlatform;
	arch: string;
	version: string;
	identity: string;
	/** macOS: `sw_vers -productVersion`; undefined elsewhere. */
	systemVersion?: string | undefined;
	/** The data format record of `<userData>` (at least this build's own). */
	dataFormatSeen: number;
}

export type LocalBuildVerdict =
	| { ok: true; version: string; arch: string }
	| { ok: false; reason: LocalBuildCheckRefusal; detail: string };

const SEMVER = /^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$/;

/**
 * Whether the running app may switch to `build`. In order: it can be read, it is Momo, it is for this platform and
 * CPU and this macOS, it is not the version already running, and it can open the data here: a build older than the
 * running one must write at least the data format this data already has (a newer build migrates forward itself).
 */
export function checkLocalBuild(
	build: LocalBuildManifest,
	running: RunningBuild,
	steps: readonly DataFormatStep[],
): LocalBuildVerdict {
	const { version, identity } = build;
	if (!version || !SEMVER.test(version) || build.archs.length === 0) {
		return { ok: false, reason: "malformed", detail: "the package names no version or no CPU type" };
	}
	if (identity !== running.identity) {
		return {
			ok: false,
			reason: "identity",
			detail: `the package is ${identity ?? "unnamed"}, not ${running.identity}`,
		};
	}
	if (build.platform !== running.platform) {
		return { ok: false, reason: "platform", detail: `a ${build.platform} package on ${running.platform}` };
	}
	if (!build.archs.includes(running.arch)) {
		return {
			ok: false,
			reason: "arch",
			detail: `built for ${build.archs.join(", ")}, this computer runs ${running.arch}`,
		};
	}
	if (build.platform === "mac") {
		const needs = build.minimumSystemVersion;
		const has = running.systemVersion;
		const order = needs && has ? compareVersions(has, needs) : null;
		if (order === null || order < 0) {
			return {
				ok: false,
				reason: "system",
				detail: `needs macOS ${needs ?? "unknown"}, this Mac runs ${has ?? "unknown"}`,
			};
		}
	}
	const order = compareVersions(version, running.version);
	if (order === null) return { ok: false, reason: "malformed", detail: `version ${version} cannot be ordered` };
	if (order === 0) return { ok: false, reason: "same-version", detail: `${version} is the version running now` };
	if (order < 0) {
		const format = dataFormatOf(version, steps);
		if (format === undefined || format < running.dataFormatSeen) {
			return {
				ok: false,
				reason: "data-format",
				detail: `${version} writes data format ${format ?? "unknown"}; the data here is format ${running.dataFormatSeen}`,
			};
		}
	}
	return { ok: true, version, arch: running.arch };
}

/* ------------------------------------------------------------- Windows setup */

/**
 * The CPU an NSIS setup installs. Electron-builder's NSIS stub is a 32-bit (i386) program whatever app it carries,
 * so its header cannot say; Momo's Windows build is x64 only (`electron-builder.win.yml` `win.target[].arch`,
 * pinned by `local-build-core.test.ts`), so an i386 setup carries x64. A setup built for x64 or arm64 says so itself.
 */
export const WINDOWS_SETUP_PAYLOAD_ARCH = "x64";

const PE_MACHINE: Record<number, string> = { 332: "i386", 34404: "x64", 43620: "arm64" };

/** What the version resource of a Windows executable says. */
export interface PeFacts {
	machine: string | undefined;
	productName: string | undefined;
	productVersion: string | undefined;
	/** VS_FIXEDFILEINFO's product version, `a.b.c` (the fourth part dropped when it is 0). */
	fixedVersion: string | undefined;
}

/**
 * The machine and version resource of a PE file (the first bytes of a setup: headers and `.rsrc` sit near its start
 * in an NSIS stub). Every offset is bounds-checked; anything out of place reads as undefined.
 */
export function readPeFacts(buf: Uint8Array): PeFacts {
	const facts: PeFacts = {
		machine: undefined,
		productName: undefined,
		productVersion: undefined,
		fixedVersion: undefined,
	};
	const view = new DataView(buf.buffer, buf.byteOffset, buf.byteLength);
	const u16 = (at: number): number | undefined =>
		at >= 0 && at + 2 <= buf.length ? view.getUint16(at, true) : undefined;
	const u32 = (at: number): number | undefined =>
		at >= 0 && at + 4 <= buf.length ? view.getUint32(at, true) : undefined;
	if (u16(0) !== 0x5a4d) return facts;
	const pe = u32(0x3c);
	if (pe === undefined || u32(pe) !== 0x4550) return facts;
	const coff = pe + 4;
	const machine = u16(coff);
	facts.machine = machine === undefined ? undefined : (PE_MACHINE[machine] ?? `0x${machine.toString(16)}`);
	const sections = u16(coff + 2);
	const optionalSize = u16(coff + 16);
	const optional = coff + 20;
	const magic = u16(optional);
	if (sections === undefined || optionalSize === undefined || sections > 96) return facts;
	const dirs = magic === 0x10b ? optional + 96 : magic === 0x20b ? optional + 112 : undefined;
	const dirCount = u32(magic === 0x20b ? optional + 108 : optional + 92);
	if (dirs === undefined || dirCount === undefined || dirCount < 3) return facts;
	const resourceRva = u32(dirs + 16);
	if (!resourceRva) return facts;
	const table = optional + optionalSize;
	const toOffset = (rva: number): number | undefined => {
		for (let i = 0; i < sections; i++) {
			const at = table + i * 40;
			const virtualSize = u32(at + 8);
			const virtualAddress = u32(at + 12);
			const rawSize = u32(at + 16);
			const rawAt = u32(at + 20);
			if (virtualSize === undefined || virtualAddress === undefined || rawSize === undefined || rawAt === undefined)
				return undefined;
			if (rva >= virtualAddress && rva < virtualAddress + Math.max(virtualSize, rawSize)) {
				const offset = rva - virtualAddress + rawAt;
				return offset < buf.length ? offset : undefined;
			}
		}
		return undefined;
	};
	const root = toOffset(resourceRva);
	if (root === undefined) return facts;
	// The resource tree: type → name → language; RT_VERSION is type 16. A high bit marks a subdirectory.
	const entry = (dir: number, id: number | null): number | undefined => {
		const named = u16(dir + 12);
		const ids = u16(dir + 14);
		if (named === undefined || ids === undefined) return undefined;
		for (let i = 0; i < Math.min(named + ids, 256); i++) {
			const name = u32(dir + 16 + i * 8);
			const target = u32(dir + 20 + i * 8);
			if (name === undefined || target === undefined) return undefined;
			if (id === null || name === id) return target;
		}
		return undefined;
	};
	const sub = (target: number | undefined): number | undefined =>
		target !== undefined && target & 0x80000000 ? root + (target & 0x7fffffff) : undefined;
	const names = sub(entry(root, 16));
	const languages = names === undefined ? undefined : sub(entry(names, null));
	const leaf = languages === undefined ? undefined : entry(languages, null);
	if (leaf === undefined || leaf & 0x80000000) return facts;
	const dataRva = u32(root + leaf);
	const dataSize = u32(root + leaf + 4);
	const start = dataRva === undefined ? undefined : toOffset(dataRva);
	if (start === undefined || dataSize === undefined) return facts;
	readVersionInfo(buf, start, Math.min(buf.length, start + dataSize), facts);
	return facts;
}

/** One VS_VERSIONINFO-style block: `wLength`, `wValueLength`, `wType`, a UTF-16 key, its value, its children. */
function readVersionInfo(buf: Uint8Array, start: number, end: number, facts: PeFacts): void {
	const view = new DataView(buf.buffer, buf.byteOffset, buf.byteLength);
	const align = (at: number): number => start + ((at - start + 3) & ~3);
	const text = (from: number, to: number): { value: string; next: number } => {
		let value = "";
		let at = from;
		while (at + 2 <= to) {
			const code = view.getUint16(at, true);
			at += 2;
			if (code === 0) break;
			value += String.fromCharCode(code);
		}
		return { value, next: at };
	};
	const walk = (at: number, limit: number, depth: number, parent: string): void => {
		let visited = 0;
		while (at + 6 <= limit && visited++ < 64 && depth < 4) {
			const length = view.getUint16(at, true);
			const valueLength = view.getUint16(at + 2, true);
			const type = view.getUint16(at + 4, true);
			if (length < 6 || at + length > limit) return;
			const blockEnd = at + length;
			const key = text(at + 6, blockEnd);
			const valueAt = align(key.next);
			let childrenAt = valueAt;
			if (key.value === "VS_VERSION_INFO" && valueLength >= 52 && valueAt + 52 <= blockEnd) {
				if (view.getUint32(valueAt, true) === 0xfeef04bd) {
					const ms = view.getUint32(valueAt + 16, true);
					const ls = view.getUint32(valueAt + 20, true);
					const parts = [ms >>> 16, ms & 0xffff, ls >>> 16, ls & 0xffff];
					facts.fixedVersion = (parts[3] === 0 ? parts.slice(0, 3) : parts).join(".");
				}
				childrenAt = align(valueAt + valueLength);
			} else if (type === 1 && parent !== "" && parent !== "VS_VERSION_INFO" && parent !== "StringFileInfo") {
				// A String: its text value (wValueLength counts characters; read up to the NUL inside the block).
				const value = text(valueAt, blockEnd).value;
				if (key.value === "ProductName") facts.productName = value;
				if (key.value === "ProductVersion") facts.productVersion = value;
				childrenAt = blockEnd;
			} else if (type === 0 && valueLength > 0) {
				childrenAt = align(valueAt + valueLength);
			}
			if (childrenAt < blockEnd) walk(childrenAt, blockEnd, depth + 1, key.value);
			at = align(blockEnd);
		}
	};
	walk(start, end, 0, "");
}

/**
 * A Windows setup's manifest from its PE facts. The version is the version resource's ProductVersion string; when
 * both it and the fixed version are there, their numbers must agree, or the package is taken as tampered with.
 */
export function windowsManifest(facts: PeFacts): LocalBuildManifest {
	const named = facts.productVersion?.trim();
	let version = named || facts.fixedVersion;
	if (named && facts.fixedVersion) {
		const core = /^(\d+\.\d+\.\d+)/.exec(named)?.[1];
		if (core === undefined || compareVersions(core, facts.fixedVersion) !== 0) version = undefined;
	}
	const machine = facts.machine;
	const archs =
		machine === "i386" ? [WINDOWS_SETUP_PAYLOAD_ARCH] : machine === "x64" || machine === "arm64" ? [machine] : [];
	return { platform: "windows", identity: facts.productName?.trim() || undefined, version, archs };
}
