/**
 * The Windows setup cache, `%LOCALAPPDATA%\momo-updater` (electron-updater's `updaterCacheDirName`). It holds only an
 * update still to install (the owner's rule: no leftovers, no backups). Two copies of every setup used to stay, about
 * 600 MB together: the setup the updater downloaded to `pending\`, after it had installed, and `installer.exe`, the
 * copy of itself electron-builder's NSIS script leaves at every install for electron-updater's differential download,
 * which Momo never makes (it fetches whole setups and checks their SHA-512).
 */

import { promises as fs } from "node:fs";
import * as path from "node:path";
import { compareVersions } from "../shared/version";
import { UPDATE_ASSETS } from "./update-release";

/** The NSIS setup's copy of itself (`APP_INSTALLER_STORE_FILE`, app-builder-lib's `NsisTarget`). */
export const NSIS_SELF_COPY = "installer.exe";

/** The downloaded setup in `pending\`, its version marker and an interrupted download of it. */
export function pendingSetupFiles(setup: string): string[] {
	return [setup, `${setup}.version`, `${setup}.partial`];
}

export interface PrunedInstallerCache {
	readonly removed: string[];
	readonly bytes: number;
	readonly failed: { readonly file: string; readonly reason: string }[];
}

/**
 * Removes from `root` every setup the running `version` has no more use for: the NSIS self-copy, anything else in
 * `pending\`, and the downloaded setup once its version (the `.version` marker beside it) is not newer than `version`,
 * because that install has happened or was superseded. A setup for a newer version is an update still to install and
 * stays with its marker and partial download; so does a setup without a marker, whose version nobody knows (one put
 * there by hand, as the release's installed-update check does). A file that cannot go (a setup still running) stays
 * for the next start; the others still go.
 */
export async function pruneInstallerCache(root: string, version: string): Promise<PrunedInstallerCache> {
	const pending = path.join(root, "pending");
	const setup = UPDATE_ASSETS.windows;
	const marker = await fs.readFile(path.join(pending, `${setup}.version`), "utf8").then(
		text => text.trim(),
		() => undefined,
	);
	const order = marker === undefined ? null : compareVersions(marker, version);
	const keepSetup = marker === undefined || marker === "" || order === null || order > 0;
	const kept = new Set(keepSetup ? pendingSetupFiles(setup) : []);
	const names = await fs.readdir(pending).catch(() => [] as string[]);
	const doomed = [
		path.join(root, NSIS_SELF_COPY),
		...names.filter(name => !kept.has(name)).map(name => path.join(pending, name)),
	];
	const removed: string[] = [];
	const failed: { file: string; reason: string }[] = [];
	let bytes = 0;
	for (const file of doomed) {
		const stat = await fs.lstat(file).catch(() => undefined);
		if (!stat?.isFile()) continue;
		try {
			await fs.rm(file);
			removed.push(file);
			bytes += stat.size;
		} catch (error) {
			failed.push({ file, reason: error instanceof Error ? error.message : String(error) });
		}
	}
	return { removed, bytes, failed };
}
