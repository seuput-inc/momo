/**
 * Shared contract for the 3-backend multi-agent Rust runtime (`crates/agent/src/agent/{types,service,registry}.rs`).
 *
 * Uses `zod/mini` so first-screen renderer bundles never pull classic Zod's authoring/JSON-Schema code.
 * Every field name and discriminated-union tag mirrors Rust serde serialization byte for byte.
 */

import { z } from "zod/mini";

export const BACKEND_KINDS = ["provider_cli", "omp", "direct_api"] as const;
export const BackendKindSchema = z.enum(BACKEND_KINDS);
export type BackendKind = z.infer<typeof BackendKindSchema>;

export const PROVIDER_CLI_KINDS = ["claude_code", "codex", "antigravity", "generic_pty"] as const;
export const ProviderCliKindSchema = z.enum(PROVIDER_CLI_KINDS);
export type ProviderCliKind = z.infer<typeof ProviderCliKindSchema>;

/**
 * Serde `#[serde(rename_all = "snake_case")]` wire values for Rust `DirectApiProvider`
 * (`Anthropic`, `OpenAi`, `Google`, `OpenRouter`, `OpenAiCompatible`).
 */
export const DIRECT_API_PROVIDERS = ["anthropic", "open_ai", "google", "open_router", "open_ai_compatible"] as const;
export const DirectApiProviderSchema = z.enum(DIRECT_API_PROVIDERS);
export type DirectApiProvider = z.infer<typeof DirectApiProviderSchema>;

/**
 * Mirrors Rust `BackendId` (`#[serde(tag = "kind", content = "provider", rename_all = "snake_case")]`).
 * Note: unit variant `BackendId::Omp` serializes as `{ "kind": "omp" }` with no `provider` key.
 */
export const BackendIdSchema = z.discriminatedUnion("kind", [
	z.object({
		kind: z.literal("provider_cli"),
		provider: ProviderCliKindSchema,
	}),
	z.object({
		kind: z.literal("omp"),
	}),
	z.object({
		kind: z.literal("direct_api"),
		provider: DirectApiProviderSchema,
	}),
]);
export type BackendId = z.infer<typeof BackendIdSchema>;

export const AgentCapabilitiesSchema = z.object({
	streamingText: z.boolean(),
	streamingThinking: z.boolean(),
	structuredToolCalls: z.boolean(),
	toolApprovals: z.boolean(),
	midTurnSteer: z.boolean(),
	interrupt: z.boolean(),
	resume: z.boolean(),
	idleHibernation: z.boolean(),
	mcpBridge: z.boolean(),
	builtInToolLoop: z.boolean(),
	requiresExternalCli: z.boolean(),
});
export type AgentCapabilities = z.infer<typeof AgentCapabilitiesSchema>;

export const CapabilityRequirementsSchema = z.object({
	streamingText: z.optional(z.boolean()),
	streamingThinking: z.optional(z.boolean()),
	structuredToolCalls: z.optional(z.boolean()),
	toolApprovals: z.optional(z.boolean()),
	midTurnSteer: z.optional(z.boolean()),
	interrupt: z.optional(z.boolean()),
	resume: z.optional(z.boolean()),
	idleHibernation: z.optional(z.boolean()),
	mcpBridge: z.optional(z.boolean()),
	noExternalCli: z.optional(z.boolean()),
});
export type CapabilityRequirements = z.infer<typeof CapabilityRequirementsSchema>;

export const CAPABILITY_REQUIREMENT_KEYS = [
	"streaming_text",
	"streaming_thinking",
	"structured_tool_calls",
	"tool_approvals",
	"mid_turn_steer",
	"interrupt",
	"resume",
	"idle_hibernation",
	"mcp_bridge",
	"no_external_cli",
] as const;
export type CapabilityRequirementKey = (typeof CAPABILITY_REQUIREMENT_KEYS)[number];

export const DISCOVERY_SOURCES = ["user_install", "managed_copy", "environment_credentials", "builtin"] as const;
export const DiscoverySourceSchema = z.enum(DISCOVERY_SOURCES);
export type DiscoverySource = z.infer<typeof DiscoverySourceSchema>;

export const INSTALL_STATUSES = ["available", "version_too_old", "missing", "unauthenticated", "broken"] as const;
export const InstallStatusSchema = z.enum(INSTALL_STATUSES);
export type InstallStatus = z.infer<typeof InstallStatusSchema>;

export const AUTH_READINESS_VALUES = [
	"ready",
	"missing_credentials",
	"managed_by_cli",
	"not_required",
	"unknown",
] as const;
export const AuthReadinessSchema = z.enum(AUTH_READINESS_VALUES);
export type AuthReadiness = z.infer<typeof AuthReadinessSchema>;

export const HEALTH_STATUSES = ["healthy", "degraded", "unauthenticated", "unavailable"] as const;
export const HealthStatusSchema = z.enum(HEALTH_STATUSES);
export type HealthStatus = z.infer<typeof HealthStatusSchema>;

export const APPROVAL_MODES = ["ask", "auto_approve", "read_only", "full_access"] as const;
export const ApprovalModeSchema = z.enum(APPROVAL_MODES);
export type ApprovalMode = z.infer<typeof ApprovalModeSchema>;

export const SESSION_LIFECYCLE_STATES = [
	"starting",
	"ready",
	"running",
	"waiting_for_approval",
	"hibernating",
	"hibernated",
	"stopping",
	"stopped",
	"error",
] as const;
export const SessionLifecycleStateSchema = z.enum(SESSION_LIFECYCLE_STATES);
export type SessionLifecycleState = z.infer<typeof SessionLifecycleStateSchema>;

export const ResumeHandleSchema = z.object({
	backend: BackendIdSchema,
	nativeId: z.string(),
	cwd: z.optional(z.string()),
	checkpointCursor: z.optional(z.string()),
	metadata: z.optional(z.record(z.string(), z.string())),
});
export type ResumeHandle = z.infer<typeof ResumeHandleSchema>;

export const BackendSummarySchema = z.object({
	backend: BackendIdSchema,
	kind: BackendKindSchema,
	name: z.string(),
	displayName: z.string(),
	status: InstallStatusSchema,
	available: z.boolean(),
	source: z.optional(DiscoverySourceSchema),
	executablePath: z.optional(z.string()),
	version: z.optional(z.string()),
	authReadiness: AuthReadinessSchema,
	capabilities: AgentCapabilitiesSchema,
	detail: z.optional(z.string()),
});
export type BackendSummary = z.infer<typeof BackendSummarySchema>;

export const ListBackendsResponseSchema = z.object({
	backends: z.array(BackendSummarySchema),
	availableCount: z.number(),
	defaultPreferenceOrder: z.array(BackendIdSchema),
});
export type ListBackendsResponse = z.infer<typeof ListBackendsResponseSchema>;

export const DetectBackendsRequestSchema = z.object({
	probeVersions: z.optional(z.boolean()),
	timeoutMs: z.optional(z.number()),
});
export type DetectBackendsRequest = z.infer<typeof DetectBackendsRequestSchema>;

export const DetectBackendsResponseSchema = z.object({
	backends: z.array(BackendSummarySchema),
	availableCount: z.number(),
	scannedAtMs: z.number(),
});
export type DetectBackendsResponse = z.infer<typeof DetectBackendsResponseSchema>;

export const ResolveBackendRequestSchema = z.object({
	preferred: z.optional(BackendIdSchema),
	preferredKind: z.optional(BackendKindSchema),
	required: z.optional(CapabilityRequirementsSchema),
	allowFallback: z.optional(z.boolean()),
	requireInstalled: z.optional(z.boolean()),
});
export type ResolveBackendRequest = z.infer<typeof ResolveBackendRequestSchema>;

/**
 * Mirrors Rust `SkippedBackendReport` (`backend` + `#[serde(flatten)] reason: SkipReasonDto`).
 */
export const SkippedBackendReportSchema = z.discriminatedUnion("reason", [
	z.object({
		backend: BackendIdSchema,
		reason: z.literal("not_registered"),
	}),
	z.object({
		backend: BackendIdSchema,
		reason: z.literal("kind_mismatch"),
	}),
	z.object({
		backend: BackendIdSchema,
		reason: z.literal("not_installed"),
		status: InstallStatusSchema,
	}),
	z.object({
		backend: BackendIdSchema,
		reason: z.literal("missing_capabilities"),
		missing: z.array(z.string()),
	}),
]);
export type SkippedBackendReport = z.infer<typeof SkippedBackendReportSchema>;

export const ResolveBackendResponseSchema = z.object({
	backend: BackendIdSchema,
	kind: BackendKindSchema,
	fallbackUsed: z.boolean(),
	fallbackReason: z.optional(z.string()),
	capabilities: AgentCapabilitiesSchema,
	skipped: z.optional(z.array(SkippedBackendReportSchema)),
});
export type ResolveBackendResponse = z.infer<typeof ResolveBackendResponseSchema>;

export const HealthCheckResponseSchema = z.object({
	backend: BackendIdSchema,
	kind: BackendKindSchema,
	healthy: z.boolean(),
	status: HealthStatusSchema,
	installStatus: InstallStatusSchema,
	authReadiness: AuthReadinessSchema,
	executablePath: z.optional(z.string()),
	version: z.optional(z.string()),
	detail: z.optional(z.string()),
	checkedAtMs: z.number(),
});
export type HealthCheckResponse = z.infer<typeof HealthCheckResponseSchema>;

export const AgentErrorSchema = z.discriminatedUnion("code", [
	z.object({ code: z.literal("not_installed"), backend: BackendIdSchema, detail: z.string() }),
	z.object({ code: z.literal("unsupported_capability"), backend: BackendIdSchema, capability: z.string() }),
	z.object({ code: z.literal("no_matching_backend"), reason: z.string() }),
	z.object({ code: z.literal("invalid_spec"), message: z.string() }),
	z.object({ code: z.literal("invalid_resume_handle"), expected: BackendIdSchema, found: BackendIdSchema }),
	z.object({ code: z.literal("session_not_ready"), state: SessionLifecycleStateSchema }),
	z.object({ code: z.literal("spawn_failed"), message: z.string() }),
	z.object({ code: z.literal("transport"), message: z.string() }),
	z.object({ code: z.literal("protocol"), message: z.string() }),
	z.object({ code: z.literal("timeout"), operation: z.string() }),
	z.object({ code: z.literal("cancelled") }),
	z.object({
		code: z.literal("provider"),
		status: z.optional(z.number()),
		message: z.string(),
		retryable: z.optional(z.boolean()),
	}),
]);
export type AgentError = z.infer<typeof AgentErrorSchema>;

export type CanonicalBackendName =
	| "claude_code"
	| "codex"
	| "antigravity"
	| "generic_pty"
	| "omp"
	| "anthropic"
	| "openai"
	| "google"
	| "openrouter"
	| "openai_compatible";

/** Mirrors Rust `registry::DEFAULT_PREFERENCE_ORDER`. */
export const DEFAULT_PREFERENCE_ORDER: readonly BackendId[] = [
	{ kind: "provider_cli", provider: "claude_code" },
	{ kind: "provider_cli", provider: "codex" },
	{ kind: "omp" },
	{ kind: "provider_cli", provider: "antigravity" },
	{ kind: "direct_api", provider: "anthropic" },
	{ kind: "direct_api", provider: "open_ai" },
	{ kind: "direct_api", provider: "google" },
	{ kind: "direct_api", provider: "open_router" },
	{ kind: "direct_api", provider: "open_ai_compatible" },
	{ kind: "provider_cli", provider: "generic_pty" },
] as const;

export interface BackendDisplayMeta {
	id: BackendId;
	canonicalName: CanonicalBackendName;
	displayName: string;
	kind: BackendKind;
	/** Provider id recognized by `ProviderMark`, or null for non-vendor marks (`omp`, `generic_pty`). */
	providerMarkId: string | null;
	/** CLI binary name or API credential env hint for diagnostics/tooltips. */
	runtimeHint: string;
	optional?: boolean;
}

export const BACKEND_DISPLAY_META: Readonly<Record<CanonicalBackendName, BackendDisplayMeta>> = {
	claude_code: {
		id: { kind: "provider_cli", provider: "claude_code" },
		canonicalName: "claude_code",
		displayName: "Claude Code",
		kind: "provider_cli",
		providerMarkId: "anthropic",
		runtimeHint: "claude",
	},
	codex: {
		id: { kind: "provider_cli", provider: "codex" },
		canonicalName: "codex",
		displayName: "Codex CLI",
		kind: "provider_cli",
		providerMarkId: "openai",
		runtimeHint: "codex",
	},
	antigravity: {
		id: { kind: "provider_cli", provider: "antigravity" },
		canonicalName: "antigravity",
		displayName: "Antigravity CLI",
		kind: "provider_cli",
		providerMarkId: "antigravity-cli",
		runtimeHint: "agy",
	},
	generic_pty: {
		id: { kind: "provider_cli", provider: "generic_pty" },
		canonicalName: "generic_pty",
		displayName: "Generic PTY",
		kind: "provider_cli",
		providerMarkId: null,
		runtimeHint: "pty",
	},
	omp: {
		id: { kind: "omp" },
		canonicalName: "omp",
		displayName: "OMP",
		kind: "omp",
		providerMarkId: null,
		runtimeHint: "omp",
		optional: true,
	},
	anthropic: {
		id: { kind: "direct_api", provider: "anthropic" },
		canonicalName: "anthropic",
		displayName: "Anthropic API",
		kind: "direct_api",
		providerMarkId: "anthropic",
		runtimeHint: "ANTHROPIC_API_KEY",
	},
	openai: {
		id: { kind: "direct_api", provider: "open_ai" },
		canonicalName: "openai",
		displayName: "OpenAI API",
		kind: "direct_api",
		providerMarkId: "openai",
		runtimeHint: "OPENAI_API_KEY",
	},
	google: {
		id: { kind: "direct_api", provider: "google" },
		canonicalName: "google",
		displayName: "Google Gemini API",
		kind: "direct_api",
		providerMarkId: "google",
		runtimeHint: "GEMINI_API_KEY",
	},
	openrouter: {
		id: { kind: "direct_api", provider: "open_router" },
		canonicalName: "openrouter",
		displayName: "OpenRouter API",
		kind: "direct_api",
		providerMarkId: "openrouter",
		runtimeHint: "OPENROUTER_API_KEY",
	},
	openai_compatible: {
		id: { kind: "direct_api", provider: "open_ai_compatible" },
		canonicalName: "openai_compatible",
		displayName: "OpenAI-Compatible API",
		kind: "direct_api",
		providerMarkId: null,
		runtimeHint: "OPENAI_COMPATIBLE_BASE_URL",
	},
};

/** Exact match to Rust `BackendId::canonical_name()`. */
export function backendKey(id: BackendId): CanonicalBackendName {
	switch (id.kind) {
		case "omp":
			return "omp";
		case "provider_cli":
			return id.provider;
		case "direct_api":
			switch (id.provider) {
				case "anthropic":
					return "anthropic";
				case "open_ai":
					return "openai";
				case "google":
					return "google";
				case "open_router":
					return "openrouter";
				case "open_ai_compatible":
					return "openai_compatible";
			}
	}
}

export function backendKindOf(id: BackendId): BackendKind {
	return id.kind;
}

export function backendIdsEqual(a: BackendId | null | undefined, b: BackendId | null | undefined): boolean {
	if (!a || !b) return false;
	return backendKey(a) === backendKey(b);
}

/** Exact match to Rust `service::backend_display_name()`. */
export function backendDisplayName(id: BackendId): string {
	return BACKEND_DISPLAY_META[backendKey(id)].displayName;
}

export function backendMeta(id: BackendId): BackendDisplayMeta {
	return BACKEND_DISPLAY_META[backendKey(id)];
}

/** Exact match to Rust `DiscoverySource::priority()`. */
export function discoverySourcePriority(source: DiscoverySource | undefined): number {
	switch (source) {
		case "user_install":
			return 4;
		case "managed_copy":
			return 3;
		case "environment_credentials":
			return 2;
		case "builtin":
			return 1;
		default:
			return 0;
	}
}

/** Exact match to Rust `AgentCapabilities::missing_for()`. */
export function missingCapabilities(
	capabilities: AgentCapabilities,
	required: CapabilityRequirements,
): CapabilityRequirementKey[] {
	const checks: ReadonlyArray<readonly [boolean | undefined, boolean, CapabilityRequirementKey]> = [
		[required.streamingText, capabilities.streamingText, "streaming_text"],
		[required.streamingThinking, capabilities.streamingThinking, "streaming_thinking"],
		[required.structuredToolCalls, capabilities.structuredToolCalls, "structured_tool_calls"],
		[required.toolApprovals, capabilities.toolApprovals, "tool_approvals"],
		[required.midTurnSteer, capabilities.midTurnSteer, "mid_turn_steer"],
		[required.interrupt, capabilities.interrupt, "interrupt"],
		[required.resume, capabilities.resume, "resume"],
		[required.idleHibernation, capabilities.idleHibernation, "idle_hibernation"],
		[required.mcpBridge, capabilities.mcpBridge, "mcp_bridge"],
		[required.noExternalCli, !capabilities.requiresExternalCli, "no_external_cli"],
	];
	const missing: CapabilityRequirementKey[] = [];
	for (const [need, have, key] of checks) {
		if (need && !have) missing.push(key);
	}
	return missing;
}

/** Exact match to Rust `AgentCapabilities::satisfies()`. */
export function capabilitiesSatisfy(capabilities: AgentCapabilities, required: CapabilityRequirements): boolean {
	return missingCapabilities(capabilities, required).length === 0;
}

export function hasAnyCapabilityRequirement(required: CapabilityRequirements | undefined): boolean {
	if (!required) return false;
	return Boolean(
		required.streamingText ||
			required.streamingThinking ||
			required.structuredToolCalls ||
			required.toolApprovals ||
			required.midTurnSteer ||
			required.interrupt ||
			required.resume ||
			required.idleHibernation ||
			required.mcpBridge ||
			required.noExternalCli,
	);
}

export function filterBackendsByCapabilities(
	backends: readonly BackendSummary[],
	required: CapabilityRequirements | undefined,
): BackendSummary[] {
	if (!required || !hasAnyCapabilityRequirement(required)) return [...backends];
	return backends.filter(entry => capabilitiesSatisfy(entry.capabilities, required));
}

export interface BackendTierGroup {
	kind: BackendKind;
	backends: BackendSummary[];
}

/** Groups backends into the 3 fixed tiers (`provider_cli`, `omp`, `direct_api`) sorted deterministically by preference order. */
export function groupBackendsByTier(
	backends: readonly BackendSummary[],
	preferenceOrder: readonly BackendId[] = DEFAULT_PREFERENCE_ORDER,
): BackendTierGroup[] {
	const rank = new Map<string, number>();
	preferenceOrder.forEach((id, index) => {
		const key = backendKey(id);
		if (!rank.has(key)) rank.set(key, index);
	});
	const sortKey = (summary: BackendSummary) => rank.get(backendKey(summary.backend)) ?? Number.MAX_SAFE_INTEGER;

	return BACKEND_KINDS.map(kind => ({
		kind,
		backends: backends
			.filter(entry => entry.kind === kind)
			.sort((a, b) => sortKey(a) - sortKey(b) || a.displayName.localeCompare(b.displayName)),
	}));
}

const KEY_VALUE_SECRET_MARKERS = [
	"bearer ",
	"x-api-key:",
	"x-api-key=",
	"authorization:",
	"anthropic_api_key=",
	"openai_api_key=",
	"openrouter_api_key=",
	"openai_compatible_api_key=",
	"api_key=",
	"api-key=",
	"token=",
	"secret=",
] as const;

const PREFIXED_SECRET_TOKENS = ["sk-ant-", "sk-proj-", "sk-or-", "sk-", "ghp_", "gho_", "AIza"] as const;
const SECRET_STOP_CHARS = new Set([" ", "\t", "\r", "\n", ",", ";", '"', "'", ")", "]", "}"]);
const MIN_TOKEN_SUFFIX_LEN = 8;

function isWordBoundaryBefore(input: string, index: number): boolean {
	if (index === 0) return true;
	const code = input.charCodeAt(index - 1);
	const isAlphaNum =
		(code >= 48 && code <= 57) || (code >= 65 && code <= 90) || (code >= 97 && code <= 122) || code === 95;
	return !isAlphaNum;
}

function isTokenChar(code: number): boolean {
	return (
		(code >= 48 && code <= 57) ||
		(code >= 65 && code <= 90) ||
		(code >= 97 && code <= 122) ||
		code === 45 ||
		code === 95 ||
		code === 46
	);
}

function redactKeyValueSecrets(input: string): string {
	const lower = input.toLowerCase();
	let out = "";
	let cursor = 0;
	while (cursor < input.length) {
		let matched: string | undefined;
		for (const marker of KEY_VALUE_SECRET_MARKERS) {
			if (lower.startsWith(marker, cursor)) {
				matched = marker;
				break;
			}
		}
		if (!matched) {
			out += input[cursor];
			cursor += 1;
			continue;
		}
		const prefixEnd = cursor + matched.length;
		out += input.slice(cursor, prefixEnd);

		let valStart = prefixEnd;
		while (valStart < input.length && input[valStart] === " ") {
			out += " ";
			valStart += 1;
		}
		if (matched === "authorization:" && lower.startsWith("bearer ", valStart)) {
			out += input.slice(valStart, valStart + 7);
			valStart += 7;
		}
		let valEnd = valStart;
		while (valEnd < input.length && !SECRET_STOP_CHARS.has(input[valEnd] ?? "")) {
			valEnd += 1;
		}
		if (valEnd > valStart) {
			out += "[REDACTED]";
			cursor = valEnd;
		} else {
			cursor = valStart;
		}
	}
	return out;
}

function redactPrefixedTokens(input: string): string {
	let out = "";
	let cursor = 0;
	while (cursor < input.length) {
		let matched: string | undefined;
		if (isWordBoundaryBefore(input, cursor)) {
			for (const prefix of PREFIXED_SECRET_TOKENS) {
				if (input.startsWith(prefix, cursor)) {
					matched = prefix;
					break;
				}
			}
		}
		if (matched) {
			let end = cursor + matched.length;
			while (end < input.length && isTokenChar(input.charCodeAt(end))) {
				end += 1;
			}
			if (end - (cursor + matched.length) >= MIN_TOKEN_SUFFIX_LEN) {
				out += "[REDACTED]";
				cursor = end;
				continue;
			}
		}
		out += input[cursor];
		cursor += 1;
	}
	return out;
}

/**
 * Defensive secret-redaction mirroring Rust `service::redact_secrets()`.
 * Scrubs credential assignments and vendor key prefixes while leaving safe diagnostics intact.
 */
export function redactBackendSecrets(input: string): string {
	return redactPrefixedTokens(redactKeyValueSecrets(input));
}

export function parseBackendId(raw: unknown): BackendId {
	return BackendIdSchema.parse(raw);
}

export function parseListBackendsResponse(raw: unknown): ListBackendsResponse {
	return ListBackendsResponseSchema.parse(raw);
}

export function parseDetectBackendsResponse(raw: unknown): DetectBackendsResponse {
	return DetectBackendsResponseSchema.parse(raw);
}

export function parseResolveBackendResponse(raw: unknown): ResolveBackendResponse {
	return ResolveBackendResponseSchema.parse(raw);
}

export function parseHealthCheckResponse(raw: unknown): HealthCheckResponse {
	return HealthCheckResponseSchema.parse(raw);
}

export function parseAgentError(raw: unknown): AgentError {
	return AgentErrorSchema.parse(raw);
}
