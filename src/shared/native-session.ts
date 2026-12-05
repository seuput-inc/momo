import { parseIpcAgentBackendId } from "./agent-backend-channels";
import type { IpcAgentBackendId } from "./ipc-types";
import { isWslSessionRef } from "./wsl-session-ref";

/**
 * Ownership metadata required to delete a Provider CLI / Direct API session's journal safely without
 * touching another backend's journal that may share the same native session identifier.
 */
export interface NativeSessionDeleteTarget {
	backend?: IpcAgentBackendId;
	resumeHandle?: unknown;
}

/**
 * Safe non-path Provider CLI / Direct API session identifier (UUID, `momo-pending-*`, `thread_*`, `direct:*`, or a
 * journal stem). Never contains path separators, `..`, whitespace, or control characters, never starts with a drive
 * (`C:`), and never matches `.jsonl`, `tab:*`, or `momo-wsl:*`.
 */
const NATIVE_SESSION_ID_RE = /^[A-Za-z0-9][A-Za-z0-9._:-]{0,255}$/;

export function isNativeSessionId(value: string): boolean {
	if (!value || value.trim() !== value) return false;
	if (/\.jsonl$/i.test(value)) return false;
	if (value.startsWith("tab:") || isWslSessionRef(value)) return false;
	if (value.includes("..") || value.includes("/") || value.includes("\\")) return false;
	// A Windows drive-relative path (`C:relative`): no backend's id is one letter and a colon.
	if (/^[A-Za-z]:/.test(value)) return false;
	return NATIVE_SESSION_ID_RE.test(value);
}

/**
 * A saved session's key that names no file to show or open here: a Provider CLI / Direct API session ID, or a Windows
 * WSL session reference (`momo-wsl:<key>`, which only the core resolves). Its row copies it as an ID and has no
 * "Show in folder".
 */
export function isNonFileSessionKey(value: string): boolean {
	return isNativeSessionId(value) || isWslSessionRef(value);
}

/**
 * A session reference a tab opens by: a stock `.jsonl` session file path or a safe Provider CLI / Direct API native
 * session ID. A paired host's `tab.open` and `sessions.kindFor` take exactly these.
 */
export function isSessionRef(value: string): boolean {
	return value.endsWith(".jsonl") || isNativeSessionId(value);
}

/** True when `value` is either a stock `.jsonl` session file path or a safe Provider CLI / Direct API native session ID. */
export function isDeletableSessionPath(value: unknown): value is string {
	return typeof value === "string" && isSessionRef(value);
}

/** Extract verified non-OMP delete target from an owning tab when `sessionPath` is a native session ID. */
export function nativeDeleteTargetOf(
	sessionPath: string | undefined,
	tab?: { backend?: IpcAgentBackendId; resumeHandle?: unknown },
): NativeSessionDeleteTarget | undefined {
	if (!sessionPath || !isNativeSessionId(sessionPath)) return undefined;
	if (!tab?.backend || tab.backend.kind === "omp" || tab.resumeHandle === undefined) return undefined;
	return { backend: tab.backend, resumeHandle: tab.resumeHandle };
}

/** Whether a sidebar row with `sessionPath` (and optional live `tab`) can be deleted safely. */
export function canDeleteSessionRow(
	sessionPath: string,
	tab?: { backend?: IpcAgentBackendId; resumeHandle?: unknown },
): boolean {
	return (
		sessionPath.startsWith("momo-journal:") ||
		(isNativeSessionId(sessionPath)
			? nativeDeleteTargetOf(sessionPath, tab) !== undefined
			: isDeletableSessionPath(sessionPath))
	);
}

/** A Direct API conversation id as the core writes it (`format_direct_resume_id`): `direct:` and a UUID. */
const DIRECT_API_SESSION_ID_RE = /^direct:[0-9A-Fa-f]{8}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{12}$/;

/** A conversation id `backend` may reopen by: Direct API's `direct:<UUID>`; any other backend's has no `:`. */
function reopenableNativeId(backend: IpcAgentBackendId, id: string): boolean {
	if (backend.kind === "direct_api" && id.startsWith("direct:")) return DIRECT_API_SESSION_ID_RE.test(id);
	return isNativeSessionId(id) && !/[\\/:]/.test(id);
}

/**
 * A folder a resume handle records, as an absolute path (POSIX `/…`, Windows `C:\…` or `\\server\share\…`) with no
 * `.`/`..` segment or NUL: the only kind a reopened conversation may run in. The host also checks it is absolute for
 * its own platform (`nativeOpen` in remote/host-services.ts).
 */
export function isCleanAbsoluteFolder(value: string): boolean {
	if (!value || value.includes("\0")) return false;
	if (!/^(?:\/(?!\/)|[A-Za-z]:[\\/]|\\\\[^\\/]+[\\/][^\\/]+)/.test(value)) return false;
	return !value.split(/[\\/]/).some(segment => segment === "." || segment === "..");
}

/**
 * The resume handle of a closed non-OMP tab reopening by its conversation id, or null when the request is not one: an
 * explicit non-OMP `backend`, a handle of that same backend, a `sessionPath` that is the handle's id and no path, and
 * a recorded folder (if any) that is a clean absolute path. Anything else (OMP, an omitted backend, a WSL key, a path,
 * a mismatched handle, a relative or `..` folder) is no such reopen. This computer's windows (tab-spawn.ts) and a
 * paired device's `tab.open` (remote/host-services.ts) check alike.
 */
export function nativeCliResume(
	backend: IpcAgentBackendId | undefined,
	handle: unknown,
	sessionPath: string,
): { backend: IpcAgentBackendId; nativeId: string; cwd?: string } | null {
	// Both ids must be backends this build knows (kind and provider), not only the same kind: an unknown provider
	// would otherwise reach the core, which starts an OMP session in its place.
	const asked = parseIpcAgentBackendId(backend);
	if (!asked || asked.kind === "omp") return null;
	if (!handle || typeof handle !== "object") return null;
	const { backend: own, nativeId, cwd } = handle as Record<string, unknown>;
	const recorded = parseIpcAgentBackendId(own);
	if (!recorded || recorded.kind === "omp" || recorded.kind !== asked.kind || recorded.provider !== asked.provider)
		return null;
	// A conversation id, never a file: no separator, drive, WSL key or dot segment can pass as one.
	if (nativeId !== sessionPath || !reopenableNativeId(asked, sessionPath)) return null;
	if (cwd !== undefined && cwd !== null && cwd !== "" && (typeof cwd !== "string" || !isCleanAbsoluteFolder(cwd)))
		return null;
	return { backend: asked, nativeId, ...(typeof cwd === "string" && cwd ? { cwd } : {}) };
}

/** The owning account a non-OMP resume handle records (`metadata.accountId`), if any. */
export function resumeOwnerOf(handle: unknown): string | undefined {
	if (!handle || typeof handle !== "object") return undefined;
	const { metadata } = handle as { metadata?: unknown };
	const owner = metadata && typeof metadata === "object" ? (metadata as { accountId?: unknown }).accountId : undefined;
	return typeof owner === "string" && owner ? owner : undefined;
}
