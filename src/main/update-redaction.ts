import { redactDiagnosticsText } from "../../resources/gui-bridge/redactor";

/** The reason text of a failure is cut here: a log line, not the whole raw error. */
const MAX_REASON_LENGTH = 300;

/**
 * An error or reason made safe for the log: the update token and every URL (a signed asset URL carries
 * credentials in its query) are gone, then the diagnostics redactor takes what it knows.
 */
export function scrubUpdateText(text: string, secrets: readonly (string | undefined)[] = []): string {
	let out = text;
	for (const secret of secrets) if (secret) out = out.split(secret).join("<token>");
	out = out.replace(/\b[a-z][a-z0-9+.-]*:\/\/\S+/gi, "<url>");
	out = redactDiagnosticsText(out);
	return out.length <= MAX_REASON_LENGTH ? out : `${out.slice(0, MAX_REASON_LENGTH)}…`;
}
