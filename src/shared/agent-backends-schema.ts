/** The `zod/mini` schemas of the backend contract (`agent-backends.ts`). */
import { z } from "zod/mini";
import { DIRECT_API_PROVIDERS, PROVIDER_CLI_KINDS } from "./agent-backends";

/**
 * Mirrors Rust `BackendId` (`#[serde(tag = "kind", content = "provider", rename_all = "snake_case")]`).
 * Note: unit variant `BackendId::Omp` serializes as `{ "kind": "omp" }` with no `provider` key.
 */
export const BackendIdSchema = z.discriminatedUnion("kind", [
	z.object({
		kind: z.literal("provider_cli"),
		provider: z.enum(PROVIDER_CLI_KINDS),
	}),
	z.object({
		kind: z.literal("omp"),
	}),
	z.object({
		kind: z.literal("direct_api"),
		provider: z.enum(DIRECT_API_PROVIDERS),
	}),
]);

export const ResumeHandleSchema = z.object({
	backend: BackendIdSchema,
	nativeId: z.string(),
	cwd: z.optional(z.string()),
	checkpointCursor: z.optional(z.string()),
	metadata: z.optional(z.record(z.string(), z.string())),
});
