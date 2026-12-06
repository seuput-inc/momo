/**
 * The local build switch's file work (Settings › Updates & about): the picked package is copied, never followed, into
 * the updater's private folder, so the bytes the check reads are the bytes the switch installs; a Windows setup's
 * headers are read from that copy. The rules are `local-build-core.ts`; staging, the start check and the rollback
 * are the updater's own (`updater.ts`).
 */

import * as fs from "node:fs";
import * as path from "node:path";
import { pipeline } from "node:stream/promises";
import appCompatibility from "../shared/app-compatibility.json";
import type { LocalBuildCandidate, UpdateInstallMode } from "../shared/ipc-types";
import {
	checkLocalBuild,
	checkPickedFile,
	checkPickedPath,
	type LocalBuildManifest,
	type LocalBuildPlatform,
	type PeFacts,
	readPeFacts,
	windowsManifest,
} from "./local-build-core";
import { updateHost } from "./shell-host/shell-calls";
import { inspectBundleFromDmg } from "./shell-host/update-bundle";
import { systemVersion } from "./system-version";
import { scrubUpdateText } from "./update-redaction";

/** The private copy's name: one at a time, and a name the macOS staging accepts beside its releases. */
export const LOCAL_BUILD_COPY: Record<"mac" | "windows", string> = {
	mac: "momo-0.0.0-local.dmg",
	windows: "momo-local-setup.exe",
};

/** Why a copy was refused: the picked file is not a plain file Momo may read. */
export class LocalBuildPathError extends Error {
	readonly reason = "path";
}

/**
 * Copies `picked` to `destination` (which must not exist): opened without following a link where the OS allows,
 * and the opened file must be the plain file `lstat` saw, so a link swapped in between is refused too. A failed copy
 * leaves nothing behind.
 */
export async function copyPickedBuild(picked: string, destination: string): Promise<void> {
	const before = await fs.promises.lstat(picked).catch(() => undefined);
	if (
		!before ||
		checkPickedFile({ isFile: before.isFile(), isSymbolicLink: before.isSymbolicLink(), size: before.size }) !==
			undefined
	) {
		throw new LocalBuildPathError("the picked file is not a plain file Momo can read");
	}
	const noFollow = fs.constants.O_NOFOLLOW ?? 0;
	const source = await fs.promises.open(picked, fs.constants.O_RDONLY | noFollow);
	let wrote = false;
	try {
		const opened = await source.stat();
		if (!opened.isFile() || opened.ino !== before.ino || opened.dev !== before.dev || opened.size !== before.size) {
			throw new LocalBuildPathError("the picked file changed while it was opened");
		}
		await fs.promises.mkdir(path.dirname(destination), { recursive: true });
		const target = await fs.promises.open(destination, "wx", 0o600);
		wrote = true;
		await pipeline(source.createReadStream({ autoClose: false }), target.createWriteStream());
		const copied = await fs.promises.lstat(destination);
		if (copied.size !== before.size) throw new LocalBuildPathError("the copy came out short");
	} catch (error) {
		if (wrote) await fs.promises.rm(destination, { force: true }).catch(() => {});
		throw error;
	} finally {
		await source.close().catch(() => {});
	}
}

/** How much of a setup holds its headers and version resource (an NSIS stub's sit in its first few hundred KB). */
const SETUP_HEAD_BYTES = 4 * 1024 * 1024;

/** The PE facts of a Windows setup copy. */
export async function readSetupFacts(file: string): Promise<PeFacts> {
	const handle = await fs.promises.open(file, "r");
	try {
		const head = Buffer.alloc(SETUP_HEAD_BYTES);
		const { bytesRead } = await handle.read(head, 0, head.length, 0);
		return readPeFacts(head.subarray(0, bytesRead));
	} finally {
		await handle.close();
	}
}

/**
 * Removes a staged bundle's version folder (`<updates>/<version>/Momo.app` → `<updates>/<version>`) when it is a
 * real folder directly under `updates`; anything else is left alone.
 */
export async function removeStagedFolder(updates: string, app: string): Promise<void> {
	const folder = path.dirname(app);
	if (path.dirname(folder) !== updates) return;
	const stat = await fs.promises.lstat(folder).catch(() => undefined);
	if (!stat?.isDirectory()) return;
	await fs.promises.rm(folder, { recursive: true, force: true });
}

/** What the picked package holds: the image read by the shell (macOS), the setup's headers (Windows). */
async function readLocalManifest(platform: LocalBuildPlatform, copy: string): Promise<LocalBuildManifest> {
	if (platform === "windows") return windowsManifest(await readSetupFacts(copy));
	const bundle = await inspectBundleFromDmg(copy, request => updateHost().inspectUpdateBundle(request));
	return {
		platform: "mac",
		identity: bundle.bundleId ?? undefined,
		version: bundle.version ?? undefined,
		archs: bundle.archs,
		minimumSystemVersion: bundle.minimumSystemVersion ?? undefined,
	};
}

function refused(reason: string, detail?: string, keptPick = false) {
	return { reason, detail: detail && scrubUpdateText(detail), keptPick };
}

/** Copies the picked package into the updater's folder and checks it; a refused one leaves nothing behind. */
export async function inspectLocalBuild(
	picked: unknown,
	platform: LocalBuildPlatform | undefined,
	updates: string,
	installMode: UpdateInstallMode,
	version: string,
	dataFormatSeen: number,
) {
	if (!platform) return refused("unsupported", undefined, true);
	if (platform === "mac" && installMode !== "relaunch")
		return refused("unsupported", "this copy cannot replace itself", true);
	if (checkPickedPath(picked, platform) || typeof picked !== "string") return refused("path", undefined, true);
	const copy = path.join(updates, LOCAL_BUILD_COPY[platform]);
	await fs.promises.rm(copy, { force: true });
	try {
		await copyPickedBuild(picked, copy);
	} catch (error) {
		return refused("path", error instanceof Error ? error.message : String(error));
	}
	try {
		const verdict = checkLocalBuild(
			await readLocalManifest(platform, copy),
			{
				platform,
				arch: process.arch,
				version,
				identity: platform === "mac" ? MAC_BUNDLE_ID : WINDOWS_PRODUCT_NAME,
				systemVersion: platform === "mac" ? systemVersion() : undefined,
				dataFormatSeen,
			},
			appCompatibility.dataFormats,
		);
		if (!verdict.ok) {
			await fs.promises.rm(copy, { force: true });
			return refused(verdict.reason, verdict.detail);
		}
		const candidate: LocalBuildCandidate = {
			version: verdict.version,
			platform,
			arch: verdict.arch,
			file: path.basename(picked),
		};
		return { candidate };
	} catch (error) {
		await fs.promises.rm(copy, { force: true }).catch(() => {});
		return refused("malformed", error instanceof Error ? error.message : String(error));
	}
}

/** The running app's identity a local build must match: the bundle id (macOS), the setup's ProductName (Windows). */
const MAC_BUNDLE_ID = "com.seuput.momo";
const WINDOWS_PRODUCT_NAME = "Momo";
