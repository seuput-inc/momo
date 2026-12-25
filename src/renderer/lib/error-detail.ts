import { ipcErrorCode } from "../../shared/ipc-error-codes";
import { translate } from "./i18n";

/**
 * What wraps a failure's own text on its way to the page, in any order and as often as it was passed on: a paired
 * host's refusal carries the host's `[code] ` inside this computer's.
 */
const MARKERS = /^(?:Error invoking remote method '[^']*':\s*|(?:[A-Z]\w*)?Error:\s*|\[[a-z_]+\]\s+)+/;

/**
 * Raw technical text of a caught failure, for a toast's or banner's quiet
 * secondary line — never its headline. Accepts a thrown value or a failed
 * result object (`{ error: string }`); a result object that names no cause
 * (`{ ok: false }`) has no text, never "[object Object]". Strips the wrappers
 * that only add noise: Electron's "Error invoking remote method '…': ", a
 * leading "Error: " that `String(error)` prepends, and `[code] ` markers.
 */
export function errorDetail(error: unknown): string {
	if (error == null) return "";
	let raw: string;
	if (error instanceof Error) raw = error.message;
	else if (typeof error === "string") raw = error;
	else if (typeof error === "object") return "error" in error ? errorDetail(error.error) : "";
	else raw = String(error);
	return raw.replace(MARKERS, "").trim();
}

/**
 * The localized one-sentence headline for a failure: main's coded failures
 * (shared/ipc-error-codes) get their own sentence, anything else the generic
 * "try again". The raw text belongs in `errorDetail`.
 */
export function errorMessage(error: unknown): string {
	const code = ipcErrorCode(error);
	return code ? translate(`ipcError.${code}`) : translate("toast.failedRetry");
}

/**
 * An inline failure (dialog alert, banner body, field error): `message` is
 * the localized headline, `cause` the raw failure for `ErrorDetail` under it
 * (absent when the failure is a purely local, already-localized one).
 */
export interface InlineFailure {
	message: string;
	cause?: unknown;
}

/**
 * Inline failure for a caught value or failed result: main's coded failures
 * get their own sentence, anything else the caller's `fallback` sentence. The
 * raw failure rides along as the cause, unless all it says is a bare code
 * token (a host's `wrong_code`) that the coded sentence already words.
 */
export function inlineFailure(error: unknown, fallback: string): InlineFailure {
	const code = ipcErrorCode(error);
	if (!code) return { message: fallback, cause: error };
	return { message: translate(`ipcError.${code}`), cause: /^[a-z_]+$/.test(errorDetail(error)) ? undefined : error };
}
