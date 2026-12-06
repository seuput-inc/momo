import { describe, expect, it } from "vitest";
import { registeredProviders } from "./agent-host";

function account(id: string, provider: string, modelProvider: string, modelId: string, state = "ready") {
	return {
		id,
		kind: "provider_cli",
		backend: { kind: "provider_cli", provider },
		label: id,
		enabled: true,
		identity: null,
		storage: { kind: "managed_cli_home", isolated: true },
		customBaseUrl: null,
		cachedModels: [{ id: modelId, name: modelId, provider: modelProvider, reasoning: true }],
		status: { state },
		createdAtMs: 1,
		updatedAtMs: 1,
	};
}

describe("registeredProviders", () => {
	it("names the account each model runs on, a signed-in one before an expired sibling", () => {
		const { models } = registeredProviders({
			revision: 1,
			accounts: [
				account("acc_claude_expired", "claude_code", "anthropic", "claude-opus-5-5", "needs_auth"),
				account("acc_claude", "claude_code", "anthropic", "claude-opus-5-5"),
				account("acc_agy", "antigravity", "google", "gemini-4-neon"),
				account("acc_codex", "codex", "openai-codex", "gpt-6.2-astra"),
			],
		});
		// A `set_model` of a row (the picker, `momo_session_open`) carries its account, so main switches the tab onto
		// that account's backend instead of setting `gemini-4-neon` on Claude Code.
		expect(
			models.map(model => [`${model.provider}/${model.id}`, (model as { accountId?: string }).accountId]),
		).toEqual([
			["anthropic/claude-opus-5-5", "acc_claude"],
			["google/gemini-4-neon", "acc_agy"],
			["openai-codex/gpt-6.2-astra", "acc_codex"],
		]);
	});
});
