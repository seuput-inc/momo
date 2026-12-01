import { z } from "zod";
import { SESSION_TAG_PATTERN } from "../../../resources/gui-bridge/runtime-identifiers";

export const ItemEffect = z.object({
	item: z.string().min(1).max(200),
	generation: z.number().int().positive().safe(),
	effectKey: z.string().regex(SESSION_TAG_PATTERN),
});
export const ItemTab = z.string().regex(/^item-[0-9a-f]{32}$/);
export const ItemCheck = ItemEffect.pick({ item: true, generation: true }).extend({
	session: z.string().min(1).max(32_768),
	mail: z.object({ key: z.string().min(1).max(2048), fingerprint: z.string().regex(/^[0-9a-f]{64}$/) }).nullish(),
});
export const ItemChallenge = z.object({ request: z.string().uuid(), tab: ItemTab, check: ItemCheck });
export type PeerItemCheck = z.infer<typeof ItemCheck>;
/** The most one artifact read carries (`remotebytes/artifact.rs` `ARTIFACT_CHUNK_BYTES`). */
export const ARTIFACT_CHUNK_BYTES = 4 * 1024 * 1024;
/** `host.item.artifact`: the item owner reads part of a file of its managed worker's worktree on the execution host. */
export const ItemArtifactRead = z.object({
	itemTab: ItemTab,
	path: z.string().min(1).max(1024),
	offset: z.number().int().nonnegative().safe(),
	length: z.number().int().positive().max(ARTIFACT_CHUNK_BYTES),
});
/** What the execution host's core answers for it: the dispatch its receipt holds, the file's size, its SHA-256 on the
 * read from offset 0, and the bytes. */
export const ItemArtifactPart = ItemEffect.extend({
	size: z.number().int().nonnegative().safe(),
	sha256: z
		.string()
		.regex(/^[0-9a-f]{64}$/)
		.nullable(),
	offset: z.number().int().nonnegative().safe(),
	dataBase64: z.string(),
});
/** The owner's core asks main for one part (`recallPairedArtifact`); `tab` is the receipt's `item-<effect key>`. */
export type PairedArtifactAsk = { device: string; tab: string; path: string; offset: number; length: number };
/** `host.artifacts.read`: a paired device reads an artifact the host shared with it. */
export const SharedArtifactRead = z.object({ id: z.string().regex(/^art-[0-9a-f]{32}$/) });
/** Its answer: the host's record of the artifact and its bytes. */
export const SharedArtifactAnswer = z.object({
	artifact: z.object({
		id: z.string(),
		name: z.string(),
		sha256: z.string().regex(/^[0-9a-f]{64}$/),
		size: z.number().int().nonnegative().safe(),
		device: z.string(),
		item: z.string(),
		generation: z.number().int().positive().safe(),
	}),
	dataBase64: z.string(),
});
export type PeerItemAsk = { peer: string; tab: string; pid: number; check: PeerItemCheck };
export type PeerItemVerdict = { allowed: boolean; mailKey: string | null };
export type PeerItemStep =
	| { op: "ready" }
	| { op: "accept"; effect: z.infer<typeof ItemEffect> }
	| { op: "read" }
	| { op: "worktree"; fingerprint: string }
	| { op: "treeCreated"; fingerprint: string; tree: { path: string; branch: string; baseCwd: string } }
	| { op: "open"; session?: string }
	| { op: "bind"; session: string }
	| { op: "first"; session: string; fingerprint: string }
	| { op: "confirm"; fingerprint: string };
