/** Workspace-scoped client for the same formatter used by the core's tab IPC. */
import type { IpcFsFormatResult } from "../shared/ipc-types";
import { core } from "./core/process";
import { ownEnv } from "./local/git/exec";

export async function formatWorkspace(
	root: string | null,
	request: unknown,
	store: string,
): Promise<IpcFsFormatResult> {
	const { result } = await core().call<IpcFsFormatResult>("fs.workspaceFormat", {
		root,
		request,
		store,
		env: ownEnv(),
	});
	return result;
}
