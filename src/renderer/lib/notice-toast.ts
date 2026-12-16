/**
 * The toast for stock omp's `notice` frame. omp writes these sentences in English and has no UI language, so a notice
 * whose shape is known reads in the UI's words with omp's sentence kept as the toast's detail; an unknown one keeps
 * omp's sentence under a localized title naming its source.
 */
import type { AgentSessionEvent } from "../../shared/rpc-types";
import type { ToastInput } from "../stores/toast";
import { errorDetail } from "./error-detail";
import { translate } from "./i18n";
import { turnErrorToast } from "./messages";

type NoticeEvent = Extract<AgentSessionEvent, { type: "notice" }>;
type NoticeBackend = NonNullable<NoticeEvent["backend"]>;

/** Routine tool roster changes need no action. Warnings and errors still surface. */
const QUIET_SOURCES: Record<string, true> = { vision: true, xdev: true, toolCommands: true };

const PROVIDER_LABELS: Record<string, string> = {
	antigravity: "Antigravity",
	claude_code: "Claude Code",
	codex: "Codex",
	generic_pty: "CLI",
	anthropic: "Anthropic",
	openai: "OpenAI",
	google: "Google",
	openrouter: "OpenRouter",
	openai_compatible: "OpenAI Compatible",
};

function resolveNonOmpProvider(event: NoticeEvent, fallbackBackend?: NoticeBackend): string | null {
	const backend = event.backend ?? fallbackBackend;
	if (backend && backend.kind !== "omp") {
		return PROVIDER_LABELS[backend.provider] ?? "Momo";
	}
	const code = event.code ?? event.source;
	if (!code) return null;
	if (code.startsWith("antigravity_")) return "Antigravity";
	if (code.startsWith("claude_")) return "Claude Code";
	if (code.startsWith("codex_")) return "Codex";
	if (code === "cli_exit_error" || code === "approval") return "Momo";
	return null;
}

// Stock session/session-advisors.ts `notifyFailure` and `notifyQuotaExhausted`.
const ADVISOR_UNAVAILABLE = /^Advisor(?: "[^"]*")? unavailable for (\S+): ([\s\S]+)$/;
const ADVISOR_QUOTA = /^Advisor "[^"]*" quota exhausted/;

/** One rule per source whose warnings omp words in a known shape; `null` lets the generic toast through. */
const KNOWN: Record<string, (message: string) => Omit<ToastInput, "variant" | "detail"> | null> = {
	// A compaction failure reads like a failed turn; anything unrecognized keeps a localized title.
	compaction: message => {
		const failure = turnErrorToast(message);
		return failure.kind === "unknown"
			? { title: translate("events.compactionNotice"), message: translate("toast.failedRetry") }
			: { title: failure.title, message: failure.message };
	},
	advisor: message => {
		const unavailable = ADVISOR_UNAVAILABLE.exec(message);
		if (unavailable?.[1] && unavailable[2]) {
			return {
				title: translate("events.advisorUnavailable", { model: unavailable[1] }),
				message: translate("events.advisorUnavailableBody", { reason: turnErrorToast(unavailable[2]).title }),
			};
		}
		if (ADVISOR_QUOTA.test(message)) {
			return { title: translate("events.advisorQuota"), message: translate("events.advisorQuotaBody") };
		}
		return null;
	},
};

export function noticeToast(event: NoticeEvent, fallbackBackend?: NoticeBackend): ToastInput | null {
	if (event.level === "info" && event.source && QUIET_SOURCES[event.source]) return null;
	const variant = event.level === "error" ? "error" : event.level === "warning" ? "warning" : "info";
	const provider = resolveNonOmpProvider(event, fallbackBackend);
	if (provider) {
		const code = event.code ?? event.source;
		if (code === "approval") {
			return { variant, title: translate("events.providerApproval", { provider }), message: event.message };
		}
		if (code === "antigravity_not_sent_notice") {
			return {
				variant,
				title: translate("events.providerNotice", { provider }),
				message: translate("events.turnNotSent"),
				detail: errorDetail(event.message),
			};
		}
		if (code === "antigravity_timeout_warning") {
			return {
				variant,
				title: translate("events.providerWarning", { provider }),
				message: translate("events.providerTimeout", { provider }),
				detail: errorDetail(event.message),
			};
		}
		if (variant === "error") {
			const failure = turnErrorToast(code === "antigravity_media_limit" ? code : event.message);
			if (failure.kind !== "unknown") {
				return { variant, title: failure.title, message: failure.message, detail: errorDetail(event.message) };
			}
			if (code === "antigravity_media_recovery_failed") {
				return {
					variant,
					title: translate("events.providerError", { provider }),
					message: translate("events.antigravityMediaRecoveryFailed"),
					detail: errorDetail(event.message),
				};
			}
		}
		const titleKey =
			variant === "error"
				? "events.providerError"
				: variant === "warning"
					? "events.providerWarning"
					: "events.providerNotice";
		return {
			variant,
			title: translate(titleKey, { provider }),
			message: event.message,
		};
	}
	const known = variant !== "info" && event.source ? KNOWN[event.source]?.(event.message) : null;
	if (known) return { variant, ...known, detail: errorDetail(event.message) };
	return {
		variant,
		...(event.source ? { title: translate("events.noticeFrom", { source: event.source }) } : {}),
		message: event.message,
	};
}
