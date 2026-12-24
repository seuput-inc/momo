import { describe, expect, it } from "vitest";
import {
	type AgentCapabilities,
	type AgentError,
	AgentErrorSchema,
	type BackendId,
	BackendIdSchema,
	backendKey,
	backendMeta,
	DEFAULT_PREFERENCE_ORDER,
	type DetectBackendsRequest,
	DetectBackendsRequestSchema,
	type DetectBackendsResponse,
	DetectBackendsResponseSchema,
	type HealthCheckResponse,
	HealthCheckResponseSchema,
	type ListBackendsResponse,
	ListBackendsResponseSchema,
	type ResolveBackendRequest,
	ResolveBackendRequestSchema,
	type ResolveBackendResponse,
	ResolveBackendResponseSchema,
	ResumeHandleSchema,
} from "./agent-backends";

const CLI_CAPS: AgentCapabilities = {
	streamingText: true,
	streamingThinking: true,
	structuredToolCalls: true,
	toolApprovals: true,
	midTurnSteer: true,
	interrupt: true,
	resume: true,
	idleHibernation: true,
	mcpBridge: true,
	builtInToolLoop: false,
	requiresExternalCli: true,
};

const DIRECT_CAPS: AgentCapabilities = {
	streamingText: true,
	streamingThinking: true,
	structuredToolCalls: true,
	toolApprovals: true,
	midTurnSteer: true,
	interrupt: true,
	resume: true,
	idleHibernation: true,
	mcpBridge: true,
	builtInToolLoop: true,
	requiresExternalCli: false,
};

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

	it("parses exact Rust AgentBackendService list_backends, detect_backends, resolve_backend, and health_check JSON snapshots", () => {
		const listWire: ListBackendsResponse = {
			backends: [
				{
					backend: { kind: "provider_cli", provider: "claude_code" },
					kind: "provider_cli",
					name: "claude_code",
					displayName: "Claude Code",
					status: "available",
					available: true,
					source: "user_install",
					executablePath: "C:\\Users\\admin\\.local\\bin\\claude.exe",
					version: "2.1.0",
					authReadiness: "managed_by_cli",
					capabilities: CLI_CAPS,
					detail: "Bearer [REDACTED]",
				},
				{
					backend: { kind: "omp" },
					kind: "omp",
					name: "omp",
					displayName: "OMP",
					status: "missing",
					available: false,
					authReadiness: "unknown",
					capabilities: CLI_CAPS,
					detail: "omp binary not found",
				},
				{
					backend: { kind: "direct_api", provider: "open_ai" },
					kind: "direct_api",
					name: "openai",
					displayName: "OpenAI API",
					status: "unauthenticated",
					available: false,
					authReadiness: "missing_credentials",
					capabilities: DIRECT_CAPS,
					detail: "OPENAI_API_KEY not set",
				},
			],
			availableCount: 1,
			defaultPreferenceOrder: [...DEFAULT_PREFERENCE_ORDER],
		};

		const parsedList = ListBackendsResponseSchema.parse(JSON.parse(JSON.stringify(listWire)));
		expect(parsedList).toEqual(listWire);

		const detectReq: DetectBackendsRequest = { probeVersions: true, timeoutMs: 2000 };
		expect(DetectBackendsRequestSchema.parse(detectReq)).toEqual(detectReq);

		const detectWire: DetectBackendsResponse = {
			backends: listWire.backends,
			availableCount: 1,
			scannedAtMs: 1_795_000_000_000,
		};
		expect(DetectBackendsResponseSchema.parse(JSON.parse(JSON.stringify(detectWire)))).toEqual(detectWire);

		const resolveReq: ResolveBackendRequest = {
			preferred: { kind: "provider_cli", provider: "claude_code" },
			required: { streamingText: true, structuredToolCalls: true },
			allowFallback: true,
			requireInstalled: true,
		};
		expect(ResolveBackendRequestSchema.parse(resolveReq)).toEqual(resolveReq);

		const resolveWire: ResolveBackendResponse = {
			backend: { kind: "provider_cli", provider: "antigravity" },
			kind: "provider_cli",
			fallbackUsed: true,
			fallbackReason:
				"preferred backend `claude_code` unavailable (not installed (missing)); fell back to `antigravity`",
			capabilities: CLI_CAPS,
			skipped: [
				{
					backend: { kind: "provider_cli", provider: "claude_code" },
					reason: "not_installed",
					status: "missing",
				},
				{
					backend: { kind: "provider_cli", provider: "generic_pty" },
					reason: "missing_capabilities",
					missing: ["structured_tool_calls", "resume"],
				},
				{
					backend: { kind: "omp" },
					reason: "not_registered",
				},
				{
					backend: { kind: "direct_api", provider: "anthropic" },
					reason: "kind_mismatch",
				},
			],
		};
		expect(ResolveBackendResponseSchema.parse(JSON.parse(JSON.stringify(resolveWire)))).toEqual(resolveWire);

		// Rust omits `skipped` and `fallbackReason` when empty/None (`skip_serializing_if`).
		const minimalResolve = {
			backend: { kind: "provider_cli", provider: "claude_code" },
			kind: "provider_cli",
			fallbackUsed: false,
			capabilities: CLI_CAPS,
		};
		expect(ResolveBackendResponseSchema.parse(minimalResolve)).toEqual(minimalResolve);

		const healthWire: HealthCheckResponse = {
			backend: { kind: "provider_cli", provider: "claude_code" },
			kind: "provider_cli",
			healthy: true,
			status: "healthy",
			installStatus: "available",
			authReadiness: "managed_by_cli",
			executablePath: "/usr/local/bin/claude",
			version: "2.1.0",
			detail: "Bearer [REDACTED]",
			checkedAtMs: 1_795_000_000_123,
		};
		expect(HealthCheckResponseSchema.parse(JSON.parse(JSON.stringify(healthWire)))).toEqual(healthWire);
	});

	it("parses ResumeHandle and every AgentError variant matching Rust types.rs", () => {
		const handle = {
			backend: { kind: "direct_api", provider: "anthropic" },
			nativeId: "direct:journal-123",
			cwd: "/workspace/project",
			checkpointCursor: "msg-42",
			metadata: { provider: "anthropic" },
		};
		expect(ResumeHandleSchema.parse(handle)).toEqual(handle);

		const errors: AgentError[] = [
			{ code: "not_installed", backend: { kind: "omp" }, detail: "missing" },
			{
				code: "unsupported_capability",
				backend: { kind: "provider_cli", provider: "generic_pty" },
				capability: "resume",
			},
			{ code: "no_matching_backend", reason: "none registered" },
			{ code: "invalid_spec", message: "empty session_id" },
			{
				code: "invalid_resume_handle",
				expected: { kind: "omp" },
				found: { kind: "provider_cli", provider: "codex" },
			},
			{ code: "session_not_ready", state: "starting" },
			{ code: "spawn_failed", message: "ENOENT" },
			{ code: "transport", message: "broken pipe" },
			{ code: "protocol", message: "invalid json" },
			{ code: "timeout", operation: "version_probe" },
			{ code: "cancelled" },
			{ code: "provider", status: 429, message: "rate limited", retryable: true },
		];
		for (const err of errors) {
			expect(AgentErrorSchema.parse(JSON.parse(JSON.stringify(err)))).toEqual(err);
		}
	});

	it("rejects malformed backend wire payloads", () => {
		expect(() => BackendIdSchema.parse({ kind: "direct_api", provider: "openai" })).toThrow();
		expect(() => BackendIdSchema.parse({ kind: "unknown_family" })).toThrow();
		expect(() =>
			HealthCheckResponseSchema.parse({
				backend: { kind: "omp" },
				kind: "omp",
				healthy: "yes",
			}),
		).toThrow();
	});
});
