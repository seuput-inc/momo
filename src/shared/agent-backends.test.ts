import { describe, expect, it } from "vitest";
import { type BackendId, backendKey, backendMeta } from "./agent-backends";
import { BackendIdSchema, ResumeHandleSchema } from "./agent-backends-schema";

describe("agent-backends shared wire contract", () => {
	it("round-trips every BackendId variant matching Rust serde adjacent tagging", () => {
		const cases: Array<{ wire: Record<string, unknown>; id: BackendId; canonical: string; label: string }> = [
			{
				wire: { kind: "provider_cli", provider: "claude_code" },
				id: { kind: "provider_cli", provider: "claude_code" },
				canonical: "claude_code",
				label: "Claude Code",
			},
			{
				wire: { kind: "provider_cli", provider: "codex" },
				id: { kind: "provider_cli", provider: "codex" },
				canonical: "codex",
				label: "Codex CLI",
			},
			{
				wire: { kind: "provider_cli", provider: "antigravity" },
				id: { kind: "provider_cli", provider: "antigravity" },
				canonical: "antigravity",
				label: "Antigravity CLI",
			},
			{
				wire: { kind: "provider_cli", provider: "generic_pty" },
				id: { kind: "provider_cli", provider: "generic_pty" },
				canonical: "generic_pty",
				label: "Generic PTY",
			},
			{
				wire: { kind: "omp" },
				id: { kind: "omp" },
				canonical: "omp",
				label: "OMP",
			},
			{
				wire: { kind: "direct_api", provider: "anthropic" },
				id: { kind: "direct_api", provider: "anthropic" },
				canonical: "anthropic",
				label: "Anthropic API",
			},
			{
				wire: { kind: "direct_api", provider: "open_ai" },
				id: { kind: "direct_api", provider: "open_ai" },
				canonical: "openai",
				label: "OpenAI API",
			},
			{
				wire: { kind: "direct_api", provider: "google" },
				id: { kind: "direct_api", provider: "google" },
				canonical: "google",
				label: "Google Gemini API",
			},
			{
				wire: { kind: "direct_api", provider: "open_router" },
				id: { kind: "direct_api", provider: "open_router" },
				canonical: "openrouter",
				label: "OpenRouter API",
			},
			{
				wire: { kind: "direct_api", provider: "open_ai_compatible" },
				id: { kind: "direct_api", provider: "open_ai_compatible" },
				canonical: "openai_compatible",
				label: "OpenAI-Compatible API",
			},
		];

		for (const entry of cases) {
			const parsed = BackendIdSchema.parse(JSON.parse(JSON.stringify(entry.wire)));
			expect(parsed).toEqual(entry.id);
			expect(backendKey(parsed)).toBe(entry.canonical);
			expect(backendMeta(parsed).displayName).toBe(entry.label);
		}
	});

	it("parses ResumeHandle as Rust types.rs writes it", () => {
		const handle = {
			backend: { kind: "direct_api", provider: "anthropic" },
			nativeId: "direct:journal-123",
			cwd: "/workspace/project",
			checkpointCursor: "msg-42",
			metadata: { provider: "anthropic" },
		};
		expect(ResumeHandleSchema.parse(handle)).toEqual(handle);
	});

	it("rejects malformed backend wire payloads", () => {
		expect(() => BackendIdSchema.parse({ kind: "direct_api", provider: "openai" })).toThrow();
		expect(() => BackendIdSchema.parse({ kind: "unknown_family" })).toThrow();
	});
});
