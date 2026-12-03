import { isWslSessionRef } from "./wsl-session-ref";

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
