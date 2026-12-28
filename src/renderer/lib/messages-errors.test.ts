import { afterEach, describe, expect, it, vi } from "vitest";
import { en } from "../locales/en";
import { useMessagesStore } from "../stores/messages";
import { useSessionStore } from "../stores/session";
import { describeTurnError, retryLastTurn, type TurnErrorKind, turnErrorToast } from "./messages";

const KINDS: TurnErrorKind[] = [
	"aborted",
	"certificate",
	"timeout",
	"connection",
	"antigravityMedia",
	"contextOverflow",
	"auth",
	"creditsOff",
	"modelUnavailable",
	"rateLimit",
	"billing",
	"lowCredit",
	"spendLimit",
	"overloaded",
	"compaction",
	"unknown",
];

describe("describeTurnError", () => {
	it.each<[string, TurnErrorKind]>([
		["Request was aborted", "aborted"],
		["AbortError: The operation was aborted.", "aborted"],
		["Unable to connect. Is the computer able to access the url?", "connection"],
		["connect ECONNREFUSED 127.0.0.1:11434", "connection"],
		["TypeError: fetch failed", "connection"],
		["getaddrinfo ENOTFOUND api.example.com", "connection"],
		["Request timed out after 300000ms", "timeout"],
		["connect ETIMEDOUT 104.18.1.1:443", "timeout"],
		["unable to verify the first certificate", "certificate"],
		["self-signed certificate in certificate chain", "certificate"],
		["Error: CERT_HAS_EXPIRED", "certificate"],
		["Antigravity couldn't take this request's images. Send fewer or smaller images.", "antigravityMedia"],
		[
			"This message's images come to 24.1 MiB, more than the 24 MiB Antigravity takes in one request, so it was not sent. Send fewer or smaller images.",
			"antigravityMedia",
		],
		["Prompt is too long: Provided 8,464 tokens, but the maximum allowed is 8,192.", "contextOverflow"],
		["This model's maximum context length is 128000 tokens.", "contextOverflow"],
		["input has too many tokens", "contextOverflow"],
		['401 {"type":"error","error":{"type":"authentication_error","message":"invalid x-api-key"}}', "auth"],
		["Error: 403 Forbidden", "auth"],
		["Invalid API key provided", "auth"],
		["No API key found for anthropic", "auth"],
		["No models available. Use /login or set an API key environment variable.", "auth"],
		["No default model selected. Use /login, set an API key environment variable, or select a local model.", "auth"],
		["No model selected", "auth"],
		["429 Too Many Requests", "rateLimit"],
		["Rate limit reached for requests per minute", "rateLimit"],
		["You exceeded your current quota, please check your plan and billing details.", "billing"],
		// The gui-bridge's refusal with Credit use off (resources/gui-bridge/credit-spend-core.ts `planSpentError`).
		[
			"usage_limit_reached: this ChatGPT account reached its plan's usage limit, which resets in about 3 hours, and Momo's Credit use setting is off, so it does not run on credits. retry-after-ms=10800000",
			"creditsOff",
		],
		['529 {"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}', "overloaded"],
		["503 Service Unavailable", "overloaded"],
		['404 {"type":"error","error":{"type":"not_found_error","message":"model: claude-old-1"}}', "modelUnavailable"],
		["The model `gpt-9` does not exist or you do not have access to it.", "modelUnavailable"],
		["models/gemini-0 is not found for API version v1beta", "modelUnavailable"],
		["Error code: model_not_found", "modelUnavailable"],
		["The model is temporarily unavailable", "overloaded"],
		["Compaction freed too little context (7.1k of 8.2k)", "compaction"],
		[
			"429 You exceeded your current quota, please check your plan and billing details. insufficient_quota",
			"billing",
		],
		["Your credit balance is too low to access the Anthropic API. Please go to Plans & Billing.", "lowCredit"],
		[
			'429 {"type":"error","error":{"type":"rate_limit_error","message":"Limit","details":{"error_code":"enforced_spend_limit_reached"}}}',
			"spendLimit",
		],
		[
			'400 {"type":"error","error":{"type":"invalid_request_error","message":"You have reached your specified workspace API usage limits."}}',
			"spendLimit",
		],
		["402 Payment Required", "billing"],
		["Something unexpected happened", "unknown"],
	])("maps %j to %s", (raw, kind) => {
		expect(describeTurnError(raw).kind).toBe(kind);
	});

	it("treats a user stop as an abort whatever the text says", () => {
		expect(describeTurnError(undefined, "aborted").kind).toBe("aborted");
		expect(describeTurnError("socket hang up", "aborted").kind).toBe("aborted");
		expect(describeTurnError(undefined, "aborted").actions).toEqual([]);
	});

	it("does not read token counts as HTTP statuses", () => {
		expect(describeTurnError("Generated 8,403 tokens before stopping").kind).toBe("unknown");
	});

	it("keeps the raw provider text as the detail", () => {
		const raw = "  connect ECONNREFUSED 127.0.0.1:11434 ";
		expect(describeTurnError(raw).detail).toBe("connect ECONNREFUSED 127.0.0.1:11434");
		expect(describeTurnError(undefined).detail).toBe("");
	});

	it("offers the recovery that fits each kind, fixing action first", () => {
		expect(describeTurnError("Unable to connect").actions).toEqual(["retry", "openProviders"]);
		expect(describeTurnError("Prompt is too long").actions).toEqual(["compact", "changeModel"]);
		expect(describeTurnError("invalid x-api-key").actions).toEqual(["openProviders", "changeModel"]);
		expect(describeTurnError("model_not_found").actions).toEqual(["changeModel", "openProviders"]);
		expect(describeTurnError("429 Too Many Requests").actions).toEqual(["retry", "changeModel"]);
		expect(describeTurnError("usage limit; Momo's Credit use setting is off").actions).toEqual([
			"openProviders",
			"changeModel",
		]);
		expect(describeTurnError("insufficient_quota").actions).toEqual(["openProviders", "changeModel"]);
		expect(describeTurnError("Overloaded").actions).toEqual(["retry", "changeModel"]);
		expect(describeTurnError("Compaction freed too little context").actions[0]).toBe("changeModel");
		expect(describeTurnError("boom").actions).toEqual(["retry", "changeModel"]);
	});

	it("has a localized title and guidance for every kind", () => {
		const keys: Record<string, string> = en;
		for (const kind of KINDS) {
			expect(keys[`turnError.${kind}.title`], kind).toBeTruthy();
			expect(keys[`turnError.${kind}.guidance`], kind).toBeTruthy();
		}
		expect(describeTurnError(undefined, "aborted")).toMatchObject({
			titleKey: "turnError.aborted.title",
			guidanceKey: "turnError.aborted.guidance",
		});
	});
});

describe("turnErrorToast", () => {
	it("offers a model or account change for a rejected model key", () => {
		for (const error of [
			"agent executor error: generating and executing: unknown model key MODEL_PLACEHOLDER_M535: model not found",
			"The model is unavailable. Choose another model or account to continue.",
		]) {
			expect(describeTurnError(error)).toMatchObject({
				kind: "modelUnavailable",
				actions: ["changeModel", "openProviders"],
			});
			expect(turnErrorToast(error).message).toMatch(/model or account/i);
		}
	});

	it("never surfaces raw provider English as the toast", () => {
		const toast = turnErrorToast("Unable to connect. Is the computer able to access the url?");
		expect(toast.kind).toBe("connection");
		expect(toast.title).toBe(en["turnError.connection.title"]);
		expect(toast.message).toBe(en["turnError.connection.guidance"]);
		expect(toast.title.split(/\s+/).length).toBeLessThanOrEqual(4);
	});
});

describe("retryLastTurn", () => {
	afterEach(() => {
		useMessagesStore.getState().reset();
		useSessionStore.getState().reset();
	});

	it("re-sends the last user prompt through the given tab rpc", async () => {
		useMessagesStore.setState({
			messages: [
				{ role: "user", content: [{ type: "text", text: "first" }], timestamp: 1 },
				{ role: "assistant", content: [], errorMessage: "Unable to connect", timestamp: 2 },
				{ role: "user", content: [{ type: "text", text: "second" }], timestamp: 3 },
			],
		});
		const rpc = {
			prompt: vi.fn(async () => ({ type: "response" as const, command: "prompt", success: true as const })),
			abortAndPrompt: vi.fn(async () => ({
				type: "response" as const,
				command: "abort_and_prompt",
				success: true as const,
			})),
		};
		const onEmpty = vi.fn();
		await retryLastTurn(onEmpty, rpc);
		expect(rpc.prompt).toHaveBeenCalledWith("second");
		expect(rpc.abortAndPrompt).not.toHaveBeenCalled();
		expect(onEmpty).not.toHaveBeenCalled();
	});

	it("reports an empty session instead of sending nothing", async () => {
		const rpc = { prompt: vi.fn(), abortAndPrompt: vi.fn() };
		const onEmpty = vi.fn();
		await retryLastTurn(onEmpty, rpc);
		expect(onEmpty).toHaveBeenCalledOnce();
		expect(rpc.prompt).not.toHaveBeenCalled();
	});
});
