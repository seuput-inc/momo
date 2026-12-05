import { codedError } from "./ipc-error-codes";

/** Includes malformed reserved keys: only the core parses them; none may be opened as a file. */
export function isWslSessionRef(value: string): boolean {
	return /^momo-wsl:/i.test(value);
}

/** Shape issued by wsl_copy::reference::format_ref. The owner still validates its registration. */
export function isIssuedWslSessionRef(value: string): boolean {
	return /^momo-wsl:[0-9a-f]{32}$/.test(value);
}

export function requireFileSession(value: string): void {
	if (isWslSessionRef(value)) throw codedError("wsl_session_unavailable", "WSL session is not a stock session file");
}
