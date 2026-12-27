/** customTypes with a dedicated card (the TUI dispatch set). */
export const CARD_TYPES: Record<string, true> = {
	advisor: true,
	"async-result": true,
	"launch-completion": true,
	"lsp-late-diagnostic": true,
	"skill-prompt": true,
	"collab-prompt": true,
	"irc:incoming": true,
	"irc:autoreply": true,
	"irc:relay": true,
	handoff: true,
};

/** Whether this customType renders as a dedicated card instead of the generic bubble. */
export function isCustomMessageCardType(customType: string | undefined): boolean {
	return customType != null && CARD_TYPES[customType] === true;
}

/** Completion rows, including their verdicts, are already part of the transcript. */
export function needsCustomMessageCard(type: string | undefined): boolean {
	return isCustomMessageCardType(type) && type !== "async-result" && type !== "launch-completion";
}

const ADVISOR_SEVERITY_KEYS: Record<string, string> = {
	nit: "chat.custom.severity.nit",
	concern: "chat.custom.severity.concern",
	blocker: "chat.custom.severity.blocker",
};

/** Stock's advisor severity (`nit` | `concern` | `blocker`) in the UI language; anything else as sent. */
export function advisorSeverityLabel(severity: string, t: (key: string) => string): string {
	const key = ADVISOR_SEVERITY_KEYS[severity];
	return key ? t(key) : severity;
}
