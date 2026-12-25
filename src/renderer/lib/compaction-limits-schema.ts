/** What the bridge answers about the committed compaction limits (Settings › Compaction limits). */
import { z } from "./rpc-schema";

export const compactionLimitsSchema = z.object({
	rows: z.array(z.object({ key: z.string(), value: z.union([z.number(), z.string()]), text: z.string() })),
});

export const compactionLimitCommitSchema = z.discriminatedUnion("ok", [
	z.object({ ok: z.literal(true), value: z.union([z.number(), z.string()]) }),
	z.object({
		ok: z.literal(false),
		modelError: z.optional(z.enum(["empty", "star", "shape"])),
		limitError: z.optional(z.enum(["percent", "invalid"])),
	}),
]);
