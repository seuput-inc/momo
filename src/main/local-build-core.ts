/** Package path and manifest checks for a local build, including compatibility with the profile's data format. */
import * as path from "node:path";
import { WIN_DRIVE } from "../shared/session-path-match";
import { compareVersions } from "../shared/version";

export type LocalBuildPlatform = "mac" | "windows";

/** Reasons the package or its path fails validation. */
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

/** What the version resource of a Windows executable says. */
export interface PeFacts {
	machine: string | null;
	productName: string | null;
	productVersion: string | null;
	/** VS_FIXEDFILEINFO's product version, `a.b.c` (the fourth part dropped when it is 0). */
	fixedVersion: string | null;
}

/**
 * A Windows setup's manifest from its PE facts. The version is the version resource's ProductVersion string; when
 * both it and the fixed version are there, their numbers must agree, or the package is taken as tampered with.
 */
export function windowsManifest(facts: PeFacts): LocalBuildManifest {
	const named = facts.productVersion?.trim();
	let version = named || facts.fixedVersion || undefined;
	if (named && facts.fixedVersion) {
		const core = /^(\d+\.\d+\.\d+)/.exec(named)?.[1];
		if (core === undefined || compareVersions(core, facts.fixedVersion) !== 0) version = undefined;
	}
	const machine = facts.machine;
	const archs =
		machine === "i386" ? [WINDOWS_SETUP_PAYLOAD_ARCH] : machine === "x64" || machine === "arm64" ? [machine] : [];
	return { platform: "windows", identity: facts.productName?.trim() || undefined, version, archs };
}
