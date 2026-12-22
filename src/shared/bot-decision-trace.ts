import { z } from "zod/mini";

// Mirrors agentctl::trace::Record. No identifiers, prompts or error strings, including on failure.
const sequence = z.int().check(z.positive());
const accepted = z.boolean();
const phase = z.enum(["checking", "continuing", "replan", "halted"]);
const outcome = z.enum(["fired", "duplicate", "expired", "deleted", "revalidationFailed"]);
// Use the same regex as z.hash("sha256") without pulling all formats into the shared Zod chunk.
const cacheHash = z.string().check(z.regex(z.regexes.sha256_hex), z.lowercase());
const decision = z.discriminatedUnion("event", [
	z.strictObject({ sequence, event: z.literal("toolSearch"), hit: z.boolean() }),
	z.strictObject({ sequence, event: z.literal("completionEvidence"), accepted }),
	z.strictObject({ sequence, event: z.literal("finishCheck"), accepted }),
	z.strictObject({ sequence, event: z.literal("continuation"), phase }),
	z.strictObject({ sequence, event: z.literal("turn"), resume: z.boolean() }),
	z.strictObject({ sequence, event: z.literal("memory"), distilled: z.boolean() }),
	z.strictObject({ sequence, event: z.literal("schedule"), outcome }),
	z.strictObject({ sequence, event: z.literal("cachePrefix"), hash: cacheHash }),
]);
export const BotDecisionTraceSchema = z.strictObject({
	enabled: z.boolean(),
	records: z.array(decision).check(z.maxLength(256)),
});
export type BotDecisionTrace = z.infer<typeof BotDecisionTraceSchema>;
export type BotDecision = BotDecisionTrace["records"][number];
