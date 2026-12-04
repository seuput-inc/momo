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
 * journal stem). Never contains path separators, `..`, whitespace, or control characters, and never matches `.jsonl`,
 * `tab:*`, or `momo-wsl:*`.
 */
const NATIVE_SESSION_ID_RE = /^[A-Za-z0-9][A-Za-z0-9._:-]{0,255}$/;

export function isNativeSessionId(value: string): boolean {
	if (!value || value.trim() !== value) return false;
	if (/\.jsonl$/i.test(value)) return false;
	if (value.startsWith("tab:") || isWslSessionRef(value)) return false;
	if (value.includes("..") || value.includes("/") || value.includes("\\")) return false;
	return NATIVE_SESSION_ID_RE.test(value);
}

/** True when `value` is either a stock `.jsonl` session file path or a safe Provider CLI / Direct API native session ID. */
export function isDeletableSessionPath(value: unknown): value is string {
	return typeof value === "string" && (value.endsWith(".jsonl") || isNativeSessionId(value));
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
	return isNativeSessionId(sessionPath)
		? nativeDeleteTargetOf(sessionPath, tab) !== undefined
		: isDeletableSessionPath(sessionPath);
}

/**
 * The resume handle of a closed non-OMP tab reopening by its conversation id, or null when the request is not one: an
 * explicit non-OMP `backend`, a handle of that same backend, and a `sessionPath` that is the handle's id and no path.
 * Anything else (OMP, an omitted backend, a WSL key, a path, a mismatched handle) is a stock session file to look up.
 * This computer's windows (tab-spawn.ts) and a paired device's `tab.open` (remote/host-services.ts) check alike.
 */
export function nativeCliResume(
	backend: IpcAgentBackendId | undefined,
	handle: unknown,
	sessionPath: string,
): { backend: IpcAgentBackendId; nativeId: string; cwd?: string } | null {
	if (!backend || backend.kind === "omp") return null;
	if (!handle || typeof handle !== "object") return null;
	const { backend: own, nativeId, cwd } = handle as Record<string, unknown>;
	if (!own || typeof own !== "object") return null;
	const { kind, provider } = own as Record<string, unknown>;
	if (kind !== backend.kind || provider !== backend.provider) return null;
	// A conversation id, never a file: no separator, drive, WSL key or dot segment can pass as one.
	if (nativeId !== sessionPath || !isNativeSessionId(sessionPath) || /[\\/:]/.test(sessionPath)) return null;
	return { backend, nativeId, ...(typeof cwd === "string" && cwd ? { cwd } : {}) };
}
