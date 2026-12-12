/** Agent Control resolves the receiving tab. Its attachments and page uploads share one sender and queue. */
import { ipcErrorCode } from "../../shared/ipc-error-codes";
import type { IpcFsUploadToHostResult } from "../../shared/ipc-types";
import { core } from "../core/process";

export async function uploadToHost(
	target: { device: string; tab: string; window: number | undefined },
	name: string,
	data: Uint8Array,
): Promise<IpcFsUploadToHostResult> {
	try {
		return (
			await core().call<IpcFsUploadToHostResult>(
				"fs.uploadPeer",
				{ ...target, name },
				{ bin: data, timeoutMs: Infinity },
			)
		).result;
	} catch (error) {
		return { ok: false, error: error instanceof Error ? error.message : String(error), code: ipcErrorCode(error) };
	}
}
