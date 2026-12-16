import { describe, expect, it } from "vitest";
import { loadLocale, setLanguageOverride, translate } from "./i18n";
import { noticeToast } from "./notice-toast";

// Stock omp writes its notices in English (session/session-advisors.ts, session-maintenance.ts); the toast speaks the
// UI's language and keeps omp's sentence as its detail.
describe("noticeToast", () => {
	it("says an advisor the provider turned away in the UI's words, the provider's sentence kept as detail", () => {
		// 26 Oct 2026, the user's report: this sentence was the whole toast, titled "advisor".
		const message =
			"Advisor unavailable for openai-codex/gpt-6-astra: Codex error event: Codex is at capacity, please try again later (code=turn_rate_limit_exceeded)";
		const toast = noticeToast({ type: "notice", level: "warning", message, source: "advisor" });
		expect(toast).toEqual({
			variant: "warning",
			title: translate("events.advisorUnavailable", { model: "openai-codex/gpt-6-astra" }),
			message: translate("events.advisorUnavailableBody", { reason: translate("turnError.rateLimit.title") }),
			detail: message,
		});
	});

	it("names a named advisor and an unrecognized cause without the provider's English", () => {
		const message = 'Advisor "reviewer" unavailable for anthropic/claude-x: unexpected token in advisor frame';
		const toast = noticeToast({ type: "notice", level: "warning", message, source: "advisor" });
		expect(toast?.title).toBe(translate("events.advisorUnavailable", { model: "anthropic/claude-x" }));
		expect(toast?.message).toBe(
			translate("events.advisorUnavailableBody", { reason: translate("turnError.unknown.title") }),
		);
		expect(toast?.detail).toBe(message);
	});

	it("says an advisor's quota ran out", () => {
		const message = 'Advisor "default" quota exhausted — pausing until reset.';
		expect(noticeToast({ type: "notice", level: "warning", message, source: "advisor" })).toEqual({
			variant: "warning",
			title: translate("events.advisorQuota"),
			message: translate("events.advisorQuotaBody"),
			detail: message,
		});
	});

	it("keeps a compaction failure's humanized copy", () => {
		const toast = noticeToast({
			type: "notice",
			level: "warning",
			message: "compaction failed: 429 Too Many Requests",
			source: "compaction",
		});
		expect(toast?.title).toBe(translate("turnError.compaction.title"));
		expect(toast?.detail).toBe("compaction failed: 429 Too Many Requests");
	});

	it("titles a notice it does not know by its source in the UI's words and keeps omp's sentence", () => {
		const toast = noticeToast({ type: "notice", level: "warning", message: "Something new from omp", source: "lsp" });
		expect(toast).toEqual({
			variant: "warning",
			title: translate("events.noticeFrom", { source: "lsp" }),
			message: "Something new from omp",
		});
	});

	it("keeps tool roster changes quiet but reports a registration problem", () => {
		const event = { type: "notice", source: "toolCommands" } as const;
		expect(noticeToast({ ...event, level: "info", message: "Tool commands: added generate_image" })).toBeNull();
		for (const level of ["warning", "error"] as const) {
			expect(noticeToast({ ...event, level, message: "Registration failed" })).toMatchObject({
				variant: level,
				message: "Registration failed",
			});
		}
	});

	it("drops routine mount churn and lets an unknown advisor shape through untouched", () => {
		expect(noticeToast({ type: "notice", level: "info", message: "mounted", source: "vision" })).toBeNull();
		expect(
			noticeToast({ type: "notice", level: "info", message: "Advisor started", source: "advisor" })?.message,
		).toBe("Advisor started");
	});

	it.each(["ko", "en"] as const)("localizes Antigravity image failures in %s", async lang => {
		await loadLocale(lang);
		setLanguageOverride(lang);
		try {
			const failed = noticeToast({
				type: "notice",
				level: "error",
				code: "antigravity_media_recovery_failed",
				message: "upstream unavailable",
			});
			expect(failed?.message).toBe(translate("events.antigravityMediaRecoveryFailed"));
			expect(failed?.detail).toBe("upstream unavailable");
			for (const message of [
				"Antigravity couldn't take this request's images. Send fewer or smaller images.",
				"This message's images come to 24.1 MiB, more than the 24 MiB Antigravity takes in one request, so it was not sent. Send fewer or smaller images.",
			]) {
				const toast = noticeToast({ type: "notice", level: "error", code: "antigravity_media_limit", message });
				expect(toast).toEqual({
					variant: "error",
					title: translate("turnError.antigravityMedia.title"),
					message: translate("turnError.antigravityMedia.guidance"),
					detail: message,
				});
				expect(toast?.message).toMatch(lang === "ko" ? /이미지/ : /images/);
			}
		} finally {
			setLanguageOverride(null);
		}
	});

	it("labels non-OMP provider CLI notices with their provider name and never 'omp notice' or raw snake_case codes", () => {
		const agyBackend = { kind: "provider_cli" as const, provider: "antigravity" };
		const agyWarning = noticeToast({
			type: "notice",
			level: "warning",
			message: "Antigravity: fallback active",
			source: "antigravity_warning",
			code: "antigravity_warning",
			backend: agyBackend,
		});
		expect(agyWarning).toEqual({
			variant: "warning",
			title: translate("events.providerWarning", { provider: "Antigravity" }),
			message: "Antigravity: fallback active",
		});
		expect(agyWarning?.title).not.toContain("omp");
		expect(agyWarning?.title).not.toContain("antigravity_warning");

		const claudeError = noticeToast(
			{
				type: "notice",
				level: "error",
				message: "Unexpected CLI exit",
				source: "cli_exit_error",
				code: "cli_exit_error",
			},
			{ kind: "provider_cli", provider: "claude_code" },
		);
		expect(claudeError?.title).toBe(translate("events.providerError", { provider: "Claude Code" }));
		expect(claudeError?.title).not.toContain("omp");
		expect(claudeError?.title).not.toContain("cli_exit_error");

		const codexNotice = noticeToast({
			type: "notice",
			level: "info",
			message: "Sandbox active",
			source: "codex_notice",
			backend: { kind: "provider_cli", provider: "codex" },
		});
		expect(codexNotice?.title).toBe(translate("events.providerNotice", { provider: "Codex" }));
		expect(codexNotice?.title).not.toContain("omp");

		// Even without an explicit backend field, a non-OMP provider code never falls back to "omp notice".
		const untaggedAgy = noticeToast({
			type: "notice",
			level: "info",
			message: "Stopped before Antigravity received this message, so it was not sent.",
			source: "antigravity_not_sent_notice",
		});
		expect(untaggedAgy).toEqual({
			variant: "info",
			title: translate("events.providerNotice", { provider: "Antigravity" }),
			message: translate("events.turnNotSent"),
			detail: "Stopped before Antigravity received this message, so it was not sent.",
		});
		expect(untaggedAgy?.title).not.toContain("omp");
		expect(untaggedAgy?.title).not.toContain("antigravity_not_sent_notice");
	});
});
