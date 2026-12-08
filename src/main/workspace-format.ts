/**
 * `fs:format` (#77 unit 11, F05), forwarded here by the core's fs port: the Files editor's formatter. Main only
 * resolves the file in the calling tab's folder (`resolveWithin`, as `fs:mutate` does) and hands the core the
 * environment it runs programs in; whether the repository's command may run, the run itself and every bound on it
 * (timeout, output caps, links, paths outside the folder) are the core's (`crates/base/src/fs/format.rs`). The
 * answer is text for the editor; nothing here writes the file, so a failed or slow formatter changes nothing.
 */
import path from "node:path";
import {
	FS_WRITE_MAX_BYTES,
	type IpcFsFormatFailure,
	type IpcFsFormatRequest,
	type IpcFsFormatResult,
} from "../shared/ipc-types";
import { CoreError, core } from "./core/process";
import { runnerEnv } from "./local/git/exec";
import { resolveWithin } from "./workspace-fs";

const CORE_FAILURES: Record<string, IpcFsFormatFailure> = {
	invalid_params: "invalid",
	no_workspace: "no_workspace",
	format_bad_config: "bad_config",
	format_not_configured: "not_configured",
	format_untrusted: "untrusted",
	format_changed: "changed",
	format_path_refused: "path_refused",
	format_spawn_failed: "spawn_failed",
	format_timeout: "timeout",
	format_failed: "failed",
	format_bad_output: "bad_output",
	format_output_too_large: "too_large",
};

/** A SHA-256 in hex, as the core names a config. */
function isDigest(value: unknown): value is string {
	return typeof value === "string" && value.length === 64 && /^[0-9a-f]+$/.test(value);
}

export function failure(code: IpcFsFormatFailure, error: string): IpcFsFormatResult {
	return { ok: false, code, error };
}

/** The request as the page sent it, or null. */
export function parseFormatRequest(value: unknown): IpcFsFormatRequest | null {
	if (typeof value !== "object" || value === null || Array.isArray(value)) return null;
	const request = value as Record<string, unknown>;
	if (typeof request.path !== "string" || request.path.length === 0 || request.path.length > 4096) return null;
	const { path: file } = request;
	switch (request.action) {
		case "inspect":
			return { action: "inspect", path: file };
		case "trust":
			return isDigest(request.digest) ? { action: "trust", path: file, digest: request.digest } : null;
		case "format":
			return isDigest(request.digest) &&
				typeof request.content === "string" &&
				Buffer.byteLength(request.content, "utf8") <= FS_WRITE_MAX_BYTES
				? { action: "format", path: file, digest: request.digest, content: request.content }
				: null;
		default:
			return null;
	}
}

/** The editor's path in the tab's folder: a relative one inside it, an absolute one only when it is inside. */
function resolved(root: string, file: string): string | null {
	const rel = file.replace(/\\/g, "/").replace(/^\.\//, "");
	return resolveWithin(root, path.isAbsolute(file) ? path.normalize(file) : rel);
}

async function ask<T>(
	method: string,
	params: Record<string, unknown>,
	bin?: Uint8Array,
): Promise<{ ok: true; result: T; bin: Uint8Array } | { ok: false; failure: IpcFsFormatResult }> {
	try {
		const answer = await core().call<T>(method, params, bin ? { bin } : {});
		return { ok: true, result: answer.result, bin: answer.bin ?? new Uint8Array(0) };
	} catch (error) {
		const message = error instanceof Error ? error.message : String(error);
		const code = error instanceof CoreError ? CORE_FAILURES[error.code] : undefined;
		return { ok: false, failure: failure(code ?? "failed", message) };
	}
}

/**
 * One `fs:format` call for a tab of this computer whose folder is `root`; `store` is the allowance file
 * (`<userData>/formatter-trust.json`).
 */
export async function formatWorkspace(
	root: string | null,
	request: unknown,
	store: string,
): Promise<IpcFsFormatResult> {
	const parsed = parseFormatRequest(request);
	if (!parsed) return failure("invalid", "Invalid format request");
	if (!root) return failure("no_workspace", "No workspace");
	const file = resolved(root, parsed.path);
	switch (parsed.action) {
		case "inspect": {
			const asked = await ask<{
				configured: boolean;
				command?: string[];
				digest?: string;
				trusted: boolean;
				onSave: boolean;
			}>("fs.formatInspect", { store, root, resolved: file });
			if (!asked.ok) return asked.failure;
			return { ok: true, action: "inspect", ...asked.result };
		}
		case "trust": {
			const asked = await ask("fs.formatTrust", { store, root, digest: parsed.digest });
			return asked.ok ? { ok: true, action: "trust" } : asked.failure;
		}
		case "format": {
			const asked = await ask<{ formatter: string; changed: boolean }>(
				"fs.formatRun",
				{
					store,
					root,
					resolved: file,
					digest: parsed.digest,
					env: await runnerEnv({}),
					maxBytes: FS_WRITE_MAX_BYTES,
				},
				Buffer.from(parsed.content, "utf8"),
			);
			if (!asked.ok) return asked.failure;
			return {
				ok: true,
				action: "format",
				content: new TextDecoder("utf-8", { ignoreBOM: true }).decode(asked.bin),
				changed: asked.result.changed,
				formatter: asked.result.formatter,
			};
		}
	}
}
