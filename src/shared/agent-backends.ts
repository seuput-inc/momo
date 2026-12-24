/**
 * Shared contract for the 3-backend multi-agent Rust runtime (`crates/agent/src/agent/{types,registry}.rs`).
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

export const ResumeHandleSchema = z.object({
	backend: BackendIdSchema,
	nativeId: z.string(),
	cwd: z.optional(z.string()),
	checkpointCursor: z.optional(z.string()),
	metadata: z.optional(z.record(z.string(), z.string())),
});
export type ResumeHandle = z.infer<typeof ResumeHandleSchema>;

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

export function backendMeta(id: BackendId): BackendDisplayMeta {
	return BACKEND_DISPLAY_META[backendKey(id)];
}
