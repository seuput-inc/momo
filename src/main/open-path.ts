/**
 * Opening a path a reply or tool card names. `shell.openPath` hands the file to
 * LaunchServices / ShellExecute, which RUN an app, a `.command`, an `.exe`,
 * a `.lnk` and the like. Model text (steered by a web page, README or issue)
 * can link such a file, and one click would launch it with no prompt, so
 * launcher types are revealed in Finder / Explorer instead, never opened.
 */

import { access } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { type IpcOpenPathResult, THIS_COMPUTER_PATH_TAB } from "../shared/ipc-types";
import { core } from "./core/process";
import { resolveWithin } from "./workspace-fs";

export async function isLauncherPath(file: string, platform: NodeJS.Platform = process.platform): Promise<boolean> {
	return (await core().call<boolean>("fs.isLauncherPath", { file, windows: platform === "win32" })).result;
}

export interface OpenShell {
	openPath(file: string): Promise<string>;
	showItemInFolder(file: string): void;
}

/**
 * Opens `file` in its default app, or reveals it: always for a launcher, and as
 * the fallback when no app handles the file.
 */
export async function openLocalPath(
	file: string,
	shell: OpenShell,
	platform: NodeJS.Platform = process.platform,
): Promise<"opened" | "revealed"> {
	if (await isLauncherPath(file, platform)) {
		shell.showItemInFolder(file);
		return "revealed";
	}
	if (await shell.openPath(file)) {
		shell.showItemInFolder(file);
		return "revealed";
	}
	return "opened";
}

/** What the caller's window says of a tab: the paired device it runs on (undefined = this machine), its workspace here. */
export interface PathTabs {
	deviceOf(tabId?: string): string | undefined;
	workspaceOf(tabId?: string): string | null;
	/**
	 * The caller is one of this computer's own app windows (not a paired page, not an agent): only its sidebar lists
	 * this computer's projects and saved sessions, so only it may name `THIS_COMPUTER_PATH_TAB`.
	 */
	nativeWindow: boolean;
}

/**
 * The existing local file behind a path the renderer asks to open or reveal: "~" expands, relative paths resolve
 * inside the tab's workspace (escapes refused), absolute paths pass through (the agent can legitimately touch files
 * outside it). A path from a paired host's tab (`tabId`, else the active tab) means nothing here
 * (`remote_path_native`; the renderer falls back to the forwarded preview), and a missing file fails loudly, since both
 * shell calls fail silently. `THIS_COMPUTER_PATH_TAB` names a path of this computer's own lists (a project folder, a
 * saved session file), from one of this computer's own windows: resolved here whichever tab is active, and only one
 * absolute as written ("~/" and relative paths are refused before anything expands), as no workspace is its. From any
 * other caller (a paired page with desktop control) it is no tab at all: the active tab's rules hold, so the marker
 * never lifts a paired page past the ownership check.
 */
export async function existingLocalPath(
	target: unknown,
	tabId: string | undefined,
	tabs: PathTabs,
): Promise<{ ok: true; path: string } | IpcOpenPathResult> {
	const marked = tabId === THIS_COMPUTER_PATH_TAB;
	const thisComputer = marked && tabs.nativeWindow;
	const tab = marked ? undefined : tabId;
	if (!thisComputer && tabs.deviceOf(tab)) {
		return { ok: false, error: "The file is on another device", code: "remote_path_native" };
	}
	if (typeof target !== "string" || !target.trim()) return { ok: false, error: "Empty path", code: "empty_path" };
	if (thisComputer && !path.isAbsolute(target)) return { ok: false, error: "No workspace", code: "no_workspace" };
	let resolved = target.startsWith("~/") ? path.join(os.homedir(), target.slice(2)) : target;
	if (!path.isAbsolute(resolved)) {
		const rootAbs = thisComputer ? null : tabs.workspaceOf(tab);
		if (!rootAbs) return { ok: false, error: "No workspace", code: "no_workspace" };
		const within = resolveWithin(rootAbs, resolved);
		if (!within) return { ok: false, error: "Path escapes the workspace", code: "path_escapes_workspace" };
		resolved = within;
	}
	try {
		await access(resolved);
	} catch {
		return { ok: false, error: "File not found", code: "file_not_found" };
	}
	return { ok: true, path: resolved };
}
