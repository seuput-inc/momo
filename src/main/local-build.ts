/** Shell-side manifest and staging adapters for the core's local-build switch. */
import * as fs from "node:fs";
import * as path from "node:path";
import appCompatibility from "../shared/app-compatibility.json";
import type { LocalBuildCandidate, UpdateInstallMode } from "../shared/ipc-types";
import type { HubItem } from "./core/hub";
import {
	checkLocalBuild,
	checkPickedPath,
	type LocalBuildManifest,
	type LocalBuildPlatform,
	type PeFacts,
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

/** Read bundle metadata from the private DMG through the shell. */
async function readMacManifest(copy: string): Promise<LocalBuildManifest> {
	const bundle = await inspectBundleFromDmg(copy, request => updateHost().inspectUpdateBundle(request));
	return {
		platform: "mac",
		identity: bundle.bundleId ?? undefined,
		version: bundle.version ?? undefined,
		archs: bundle.archs,
		minimumSystemVersion: bundle.minimumSystemVersion ?? undefined,
	};
}

/** Wait for startup cleanup in the caller before handing the private copy's name to the core. */
export function prepareLocalBuild(
	picked: unknown,
	platform: LocalBuildPlatform | undefined,
	updates: string,
	installMode: UpdateInstallMode,
) {
	if (!platform) return { reason: "unsupported" };
	if (platform === "mac" && installMode !== "relaunch")
		return { reason: "unsupported", detail: "this copy cannot replace itself" };
	if (checkPickedPath(picked, platform)) return { reason: "path" };
	return { platform, copy: path.join(updates, LOCAL_BUILD_COPY[platform]) };
}

/** The core reads a Windows setup's PE facts. Only the shell can mount and inspect the macOS image. */
export async function inspectLocalBuild(item: HubItem, version: string) {
	const { platform, copy, file } = item;
	if ((platform !== "windows" && platform !== "mac") || typeof copy !== "string" || typeof file !== "string")
		return { reason: "malformed" };
	try {
		const verdict = checkLocalBuild(
			platform === "windows" ? windowsManifest(item.facts as PeFacts) : await readMacManifest(copy),
			{
				platform,
				arch: process.arch,
				version,
				identity: platform === "mac" ? "com.seuput.momo" : "Momo",
				systemVersion: platform === "mac" ? systemVersion() : undefined,
				dataFormatSeen: Number(item.dataFormatSeen),
			},
			appCompatibility.dataFormats,
		);
		if (!verdict.ok) return { reason: verdict.reason, detail: scrubUpdateText(verdict.detail) };
		const candidate: LocalBuildCandidate = { version: verdict.version, platform, arch: verdict.arch, file };
		return { candidate };
	} catch (error) {
		return { reason: "malformed", detail: scrubUpdateText(error instanceof Error ? error.message : String(error)) };
	}
}
