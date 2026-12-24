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
