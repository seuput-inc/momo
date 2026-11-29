import { describe, expect, it } from "vitest";
import {
	type AgentCapabilities,
	type AgentError,
	type BackendId,
	type BackendSummary,
	backendDisplayName,
	backendIdsEqual,
	backendKey,
	capabilitiesSatisfy,
	DEFAULT_PREFERENCE_ORDER,
	type DetectBackendsRequest,
	DetectBackendsRequestSchema,
	type DetectBackendsResponse,
	discoverySourcePriority,
	filterBackendsByCapabilities,
	groupBackendsByTier,
	type HealthCheckResponse,
	type ListBackendsResponse,
	missingCapabilities,
	parseAgentError,
	parseBackendId,
	parseDetectBackendsResponse,
	parseHealthCheckResponse,
	parseListBackendsResponse,
	parseResolveBackendResponse,
	type ResolveBackendRequest,
	ResolveBackendRequestSchema,
	type ResolveBackendResponse,
	ResumeHandleSchema,
	redactBackendSecrets,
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

const PTY_CAPS: AgentCapabilities = {
	streamingText: true,
	streamingThinking: false,
	structuredToolCalls: false,
	toolApprovals: false,
	midTurnSteer: false,
	interrupt: true,
	resume: false,
	idleHibernation: false,
	mcpBridge: false,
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
			const parsed = parseBackendId(JSON.parse(JSON.stringify(entry.wire)));
			expect(parsed).toEqual(entry.id);
			expect(backendKey(parsed)).toBe(entry.canonical);
			expect(backendDisplayName(parsed)).toBe(entry.label);
			expect(backendIdsEqual(parsed, entry.id)).toBe(true);
		}
		expect(backendIdsEqual({ kind: "omp" }, { kind: "provider_cli", provider: "claude_code" })).toBe(false);
		expect(backendIdsEqual(null, { kind: "omp" })).toBe(false);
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

		const parsedList = parseListBackendsResponse(JSON.parse(JSON.stringify(listWire)));
		expect(parsedList).toEqual(listWire);

		const detectReq: DetectBackendsRequest = { probeVersions: true, timeoutMs: 2000 };
		expect(DetectBackendsRequestSchema.parse(detectReq)).toEqual(detectReq);

		const detectWire: DetectBackendsResponse = {
			backends: listWire.backends,
			availableCount: 1,
			scannedAtMs: 1_795_000_000_000,
		};
		expect(parseDetectBackendsResponse(JSON.parse(JSON.stringify(detectWire)))).toEqual(detectWire);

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
		expect(parseResolveBackendResponse(JSON.parse(JSON.stringify(resolveWire)))).toEqual(resolveWire);

		// Rust omits `skipped` and `fallbackReason` when empty/None (`skip_serializing_if`).
		const minimalResolve = {
			backend: { kind: "provider_cli", provider: "claude_code" },
			kind: "provider_cli",
			fallbackUsed: false,
			capabilities: CLI_CAPS,
		};
		expect(parseResolveBackendResponse(minimalResolve)).toEqual(minimalResolve);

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
		expect(parseHealthCheckResponse(JSON.parse(JSON.stringify(healthWire)))).toEqual(healthWire);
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
			expect(parseAgentError(JSON.parse(JSON.stringify(err)))).toEqual(err);
		}
	});

	it("rejects malformed backend wire payloads", () => {
		expect(() => parseBackendId({ kind: "direct_api", provider: "openai" })).toThrow();
		expect(() => parseBackendId({ kind: "unknown_family" })).toThrow();
		expect(() =>
			parseHealthCheckResponse({
				backend: { kind: "omp" },
				kind: "omp",
				healthy: "yes",
			}),
		).toThrow();
	});

	it("matches Rust capability negotiation and missing capability reporting", () => {
		const strict = {
			streamingText: true,
			structuredToolCalls: true,
			resume: true,
			idleHibernation: true,
		};
		expect(capabilitiesSatisfy(PTY_CAPS, strict)).toBe(false);
		expect(missingCapabilities(PTY_CAPS, strict)).toEqual(["structured_tool_calls", "resume", "idle_hibernation"]);

		const zeroCli = { ...strict, noExternalCli: true, mcpBridge: true };
		expect(capabilitiesSatisfy(DIRECT_CAPS, zeroCli)).toBe(true);
		expect(missingCapabilities(DIRECT_CAPS, zeroCli)).toEqual([]);

		expect(capabilitiesSatisfy(CLI_CAPS, zeroCli)).toBe(false);
		expect(missingCapabilities(CLI_CAPS, zeroCli)).toEqual(["no_external_cli"]);
	});

	it("filters backends by capability and groups deterministically into the 3 tiers", () => {
		const summaries: BackendSummary[] = [
			{
				backend: { kind: "direct_api", provider: "open_router" },
				kind: "direct_api",
				name: "openrouter",
				displayName: "OpenRouter API",
				status: "available",
				available: true,
				source: "environment_credentials",
				authReadiness: "ready",
				capabilities: DIRECT_CAPS,
			},
			{
				backend: { kind: "provider_cli", provider: "codex" },
				kind: "provider_cli",
				name: "codex",
				displayName: "Codex CLI",
				status: "available",
				available: true,
				source: "user_install",
				authReadiness: "managed_by_cli",
				capabilities: CLI_CAPS,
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
			},
			{
				backend: { kind: "provider_cli", provider: "claude_code" },
				kind: "provider_cli",
				name: "claude_code",
				displayName: "Claude Code",
				status: "available",
				available: true,
				source: "user_install",
				authReadiness: "managed_by_cli",
				capabilities: CLI_CAPS,
			},
			{
				backend: { kind: "direct_api", provider: "anthropic" },
				kind: "direct_api",
				name: "anthropic",
				displayName: "Anthropic API",
				status: "available",
				available: true,
				source: "environment_credentials",
				authReadiness: "ready",
				capabilities: DIRECT_CAPS,
			},
		];

		const zeroCliOnly = filterBackendsByCapabilities(summaries, { noExternalCli: true });
		expect(zeroCliOnly.map(b => b.name)).toEqual(["openrouter", "anthropic"]);

		const grouped = groupBackendsByTier(summaries);
		expect(grouped.map(g => g.kind)).toEqual(["provider_cli", "omp", "direct_api"]);
		expect(grouped[0]?.backends.map(b => b.name)).toEqual(["claude_code", "codex"]);
		expect(grouped[1]?.backends.map(b => b.name)).toEqual(["omp"]);
		expect(grouped[2]?.backends.map(b => b.name)).toEqual(["anthropic", "openrouter"]);

		expect(discoverySourcePriority("user_install")).toBeGreaterThan(discoverySourcePriority("managed_copy"));
		expect(discoverySourcePriority("managed_copy")).toBeGreaterThan(
			discoverySourcePriority("environment_credentials"),
		);
		expect(discoverySourcePriority("environment_credentials")).toBeGreaterThan(discoverySourcePriority("builtin"));
	});

	it("scrubs secrets identically to Rust redact_secrets while preserving safe diagnostic text", () => {
		const dirty =
			"auth failed: Authorization: Bearer sk-proj-abcd1234567890, x-api-key: sk-ant-xyz987654321, OPENAI_API_KEY=mysecretvalue123, token=ghp_1234567890abcdef, AIzaSyD1234567890abcd, ANTHROPIC_API_KEY not set";
		const clean = redactBackendSecrets(dirty);
		expect(clean).not.toContain("sk-proj-");
		expect(clean).not.toContain("sk-ant-");
		expect(clean).not.toContain("mysecretvalue123");
		expect(clean).not.toContain("ghp_1234567890abcdef");
		expect(clean).not.toContain("AIzaSyD1234567890abcd");
		expect(clean).toContain("Authorization: Bearer [REDACTED]");
		expect(clean).toContain("x-api-key: [REDACTED]");
		expect(clean).toContain("OPENAI_API_KEY=[REDACTED]");
		expect(clean).toContain("ANTHROPIC_API_KEY not set");
	});
});
